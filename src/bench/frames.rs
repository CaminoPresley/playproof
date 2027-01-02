//! Where frame times come from. One file per system implements this.
use anyhow::{Result, bail, ensure};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The environment variable that tells a game where to write its frame times.
pub const LOG_VARIABLE: &str = "PLAYPROOF_FRAMES";

/// The name of the source that only repeats what the game says.
pub const OWN_LOG: &str = "frame-log";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Seconds since the game started.
    pub at: f64,
    /// Milliseconds since the frame before.
    pub ms: f64,
}

pub trait FrameSource: Send {
    /// Short name for the report, such as `presentmon`.
    fn name(&self) -> &'static str;
    /// Adds what the game needs before it starts, such as environment variables.
    fn prepare(&mut self, _game: &mut Command) -> Result<()> {
        Ok(())
    }
    /// The game now runs as `pid`.
    fn started(&mut self, _pid: u32) -> Result<()> {
        Ok(())
    }
    /// The game started another program, which may be the one that draws.
    fn joined(&mut self, _pid: u32) {}
    /// How many frames have arrived by now. None when this source only knows at the end.
    fn seen(&mut self) -> Option<usize> {
        None
    }
    /// False when the source starts late, so its first frame says nothing about the load time.
    fn sees_first_frame(&self) -> bool {
        true
    }
    /// About how many frames came before the source started.
    fn missed(&mut self) -> usize {
        0
    }
    /// The game has ended, or is about to be stopped. Returns every frame since the start.
    fn finish(self: Box<Self>) -> Result<Vec<Frame>>;
}

/// Makes a folder in which the game may write. Under sudo it runs as the real user, and the folder around this one stays
/// root's, so that nobody can put a link in place of what playproof itself writes there.
pub fn folder_for_the_game(folder: &Path) -> Result<()> {
    std::fs::create_dir(folder)?;
    #[cfg(unix)]
    if let Some((user, group)) = crate::throttle::real_user() {
        std::os::unix::fs::lchown(folder, Some(user), Some(group))?;
    }
    Ok(())
}

/// The sources that can work here, the game's own log first, and why the others cannot.
pub fn sources(folder: &Path) -> (Vec<Box<dyn FrameSource>>, Vec<String>) {
    let mut sources: Vec<Box<dyn FrameSource>> = vec![Box::new(FrameLog::new(folder.join("frames/frames.txt")))];
    let mut problems = vec![];
    match system_source(folder) {
        Ok(source) => sources.push(source),
        Err(problem) => problems.push(format!("{problem:#}")),
    }
    (sources, problems)
}

#[cfg(windows)]
fn system_source(folder: &Path) -> Result<Box<dyn FrameSource>> {
    Ok(Box::new(super::frames_windows::PresentMon::new(folder)?))
}

#[cfg(target_os = "linux")]
fn system_source(folder: &Path) -> Result<Box<dyn FrameSource>> {
    Ok(Box::new(super::frames_linux::MangoHud::new(folder)?))
}

#[cfg(target_os = "macos")]
fn system_source(_folder: &Path) -> Result<Box<dyn FrameSource>> {
    Ok(Box::new(super::frames_macos::MetalHud::new()))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn system_source(_folder: &Path) -> Result<Box<dyn FrameSource>> {
    bail!("playproof cannot yet watch a game's frames from outside on this system")
}

/// Reads the whole lines that were added to a growing file.
pub struct Tail {
    path: PathBuf,
    offset: u64,
    rest: Vec<u8>,
}

impl Tail {
    pub fn new(path: PathBuf) -> Self {
        Self { path, offset: 0, rest: vec![] }
    }

    pub fn lines(&mut self) -> Vec<String> {
        // A file that is missing, or locked by the game, is tried again next time.
        let Ok(mut file) = std::fs::File::open(&self.path) else { return vec![] };
        let mut new = vec![];
        if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_end(&mut new).is_err() {
            return vec![];
        }
        self.offset += new.len() as u64;
        // PresentMon writes UTF-16. Without its zero bytes that is plain text, as far as we read it.
        self.rest.extend(new.into_iter().filter(|&byte| byte != 0));
        let Some(end) = self.rest.iter().rposition(|&byte| byte == b'\n') else { return vec![] };
        let whole: Vec<u8> = self.rest.drain(..=end).collect();
        String::from_utf8_lossy(&whole).lines().map(|line| line.trim().to_string()).collect()
    }
}

/// Frame times the game writes itself: one line per frame, milliseconds since the frame before.
pub struct FrameLog {
    path: PathBuf,
    tail: Tail,
    start: Instant,
    ms: Vec<f64>,
    /// Seconds the frames after the first add up to.
    sum: f64,
    /// When the first frame was drawn. Lines arrive late, never early, so the earliest guess is the best one.
    first: f64,
    /// When lines last arrived.
    last: f64,
    unreadable: usize,
}

impl FrameLog {
    pub fn new(path: PathBuf) -> Self {
        let tail = Tail::new(path.clone());
        Self { path, tail, start: Instant::now(), ms: vec![], sum: 0.0, first: f64::MAX, last: 0.0, unreadable: 0 }
    }

    fn read(&mut self) {
        let lines = self.tail.lines();
        // The clock comes after the reading, which a busy disk can hold up while the game writes on. The other way
        // round, lines would seem to come from the future.
        self.take(lines, self.start.elapsed().as_secs_f64());
    }

    fn take(&mut self, lines: Vec<String>, now: f64) {
        let before = self.ms.len();
        for line in lines.iter().filter(|line| !line.is_empty()) {
            // Some languages write 16,7 on a computer set to French or German.
            match line.replace(',', ".").parse::<f64>() {
                Ok(ms) if ms.is_finite() && ms >= 0.0 => {
                    self.sum += if self.ms.is_empty() { 0.0 } else { ms / 1000.0 };
                    self.ms.push(ms);
                }
                _ => self.unreadable += 1,
            }
        }
        if self.ms.len() > before {
            self.last = now;
            self.first = self.first.min(now - self.sum);
        }
    }

    fn frames(self) -> Result<Vec<Frame>> {
        if self.ms.is_empty() && self.unreadable == 0 {
            bail!("the game wrote no frame times to the file named in {LOG_VARIABLE}");
        }
        ensure!(
            self.unreadable == 0,
            "{} lines of the game's frame log are not a number of milliseconds",
            self.unreadable
        );
        // Checked against the clock, so a log in seconds or microseconds never becomes a wrong FPS.
        let passed = self.last - self.first.max(0.0);
        ensure!(
            self.first > -0.5 && (passed < 1.0 || self.sum > passed / 2.0),
            "the game's frame log adds up to {:.2} s, but it was written in {:.2} s: each line must be real milliseconds",
            self.sum,
            self.last
        );
        let mut at = self.first.max(0.0);
        let frames = self.ms.iter().enumerate().map(|(n, &ms)| {
            at += if n == 0 { 0.0 } else { ms / 1000.0 };
            Frame { at, ms }
        });
        Ok(frames.collect())
    }
}

impl FrameSource for FrameLog {
    fn name(&self) -> &'static str {
        OWN_LOG
    }

    fn prepare(&mut self, game: &mut Command) -> Result<()> {
        if let Some(folder) = self.path.parent().filter(|folder| !folder.exists()) {
            folder_for_the_game(folder)?;
        }
        game.env(LOG_VARIABLE, &self.path);
        Ok(())
    }

    fn started(&mut self, _pid: u32) -> Result<()> {
        self.start = Instant::now();
        Ok(())
    }

    fn seen(&mut self) -> Option<usize> {
        self.read();
        Some(self.ms.len())
    }

    fn finish(mut self: Box<Self>) -> Result<Vec<Frame>> {
        self.read();
        self.frames()
    }
}

/// The columns of a CSV file, found by name.
pub struct Columns(Vec<String>);

impl Columns {
    pub fn new(header: &str) -> Self {
        Self(header.trim_start_matches('\u{feff}').split(',').map(|name| name.trim().to_lowercase()).collect())
    }

    /// The first of these columns that exists.
    pub fn find(&self, names: &[&str]) -> Option<usize> {
        names.iter().find_map(|name| self.0.iter().position(|column| column == &name.to_lowercase()))
    }

    /// Splits a row. A comma in the first column (a program's name) does not move the others.
    pub fn split<'a>(&self, row: &'a str) -> Option<Vec<&'a str>> {
        let cells: Vec<&str> = row.split(',').map(str::trim).collect();
        let extra = cells.len().checked_sub(self.0.len())?;
        Some(cells[extra..].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(text: &str, now: f64) -> Result<Vec<Frame>> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames.txt");
        std::fs::write(&path, text).unwrap();
        let mut log = FrameLog::new(path);
        let lines = log.tail.lines();
        log.take(lines, now);
        log.frames()
    }

    #[test]
    fn a_log_written_late_still_gives_the_right_times() {
        let frames = log("0\n10\n20,5\n10\n99", 3.0405).unwrap();
        assert_eq!(frames.len(), 4, "the last line is not finished");
        assert!((frames[0].at - 3.0).abs() < 1e-9);
        assert!((frames[2].at - 3.0305).abs() < 1e-9);
        assert_eq!(frames[2].ms, 20.5);
    }

    #[test]
    fn a_log_in_another_unit_is_refused() {
        let lines = |value: &str, count| format!("{value}\n").repeat(count);
        assert!(log(&lines("16.7", 300), 6.0).is_ok());
        assert!(log(&lines("16700", 300), 6.0).is_err(), "microseconds");
        assert!(log("hello\n", 1.0).is_err());
        assert!(log("", 1.0).is_err());

        // Seconds: seen growing for five seconds, while the lines add up to almost nothing.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames.txt");
        let mut slow = FrameLog::new(path.clone());
        for second in 1..=5 {
            std::fs::write(&path, lines("0.0167", 60 * second)).unwrap();
            let lines = slow.tail.lines();
            slow.take(lines, second as f64);
        }
        assert!(slow.frames().is_err());
    }

    #[test]
    fn a_comma_in_the_program_name_moves_nothing() {
        let columns = Columns::new("\u{feff}Application,ProcessID,MsBetweenPresents");
        assert_eq!(columns.find(&["FrameTime", "msBetweenPresents"]), Some(2));
        assert_eq!(columns.split("Hide, Seek.exe,7,16.6").unwrap()[1..], ["7", "16.6"]);
        assert!(columns.split("cut off,7").is_none());
    }
}
