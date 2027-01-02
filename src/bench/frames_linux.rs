//! Frame times from MangoHud's log.
use super::frames::{Columns, Frame, FrameSource, Tail};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub struct MangoHud {
    program: PathBuf,
    folder: PathBuf,
    start: Instant,
    /// A launcher and the game it starts write a log each.
    logs: BTreeMap<PathBuf, Log>,
}

impl MangoHud {
    pub fn new(folder: &Path) -> Result<Self> {
        let program = tools::find("mangohud").context("MangoHud is not installed")?;
        Ok(Self { program, folder: folder.join("mangohud"), start: Instant::now(), logs: BTreeMap::new() })
    }

    /// The log with the most frames.
    fn read(&mut self) -> Option<&Log> {
        for path in std::fs::read_dir(&self.folder).into_iter().flatten().flatten().map(|entry| entry.path()) {
            if path.extension().is_some_and(|kind| kind == "csv") && !path.to_string_lossy().ends_with("_summary.csv") {
                self.logs.entry(path.clone()).or_insert_with(|| Log::new(path)).read(self.start);
            }
        }
        self.logs.values().max_by_key(|log| log.rows.len())
    }
}

impl FrameSource for MangoHud {
    fn name(&self) -> &'static str {
        "mangohud"
    }

    fn prepare(&mut self, game: &mut Command) -> Result<()> {
        super::frames::folder_for_the_game(&self.folder)?;
        // Its own start script finds the right library for both Vulkan and OpenGL games.
        let mut wrapped = Command::new(&self.program);
        wrapped.arg(game.get_program()).args(game.get_args());
        for (name, value) in game.get_envs() {
            match value {
                Some(value) => wrapped.env(name, value),
                None => wrapped.env_remove(name),
            };
        }
        if let Some(folder) = game.get_current_dir() {
            wrapped.current_dir(folder);
        }
        // Invisible through alpha, because some versions log nothing under `no_display`.
        let settings = "log_interval=0,autostart_log=1,alpha=0,background_alpha=0";
        wrapped.env("MANGOHUD_CONFIG", format!("output_folder={},{settings}", self.folder.display()));
        *game = wrapped;
        Ok(())
    }

    fn started(&mut self, _pid: u32) -> Result<()> {
        self.start = Instant::now();
        Ok(())
    }

    fn seen(&mut self) -> Option<usize> {
        Some(self.read().map_or(0, |log| log.rows.len()))
    }

    /// The log starts a second after the game's first picture.
    fn sees_first_frame(&self) -> bool {
        false
    }

    fn missed(&mut self) -> usize {
        self.read().map_or(0, Log::missed)
    }

    fn finish(mut self: Box<Self>) -> Result<Vec<Frame>> {
        let frames = self.read().map(Log::frames).unwrap_or_default();
        ensure!(!frames.is_empty(), "MangoHud logged no frames: it works with Vulkan and OpenGL games only");
        Ok(frames)
    }
}

struct Log {
    tail: Tail,
    columns: Option<(Columns, [usize; 3])>,
    /// FPS, frame time, and seconds since the log began.
    rows: Vec<[f64; 3]>,
    /// Seconds from the game's start to the log's. Rows arrive late, never early, so the earliest guess is best.
    began: f64,
}

impl Log {
    fn new(path: PathBuf) -> Self {
        Self { tail: Tail::new(path), columns: None, rows: vec![], began: f64::MAX }
    }

    fn read(&mut self, start: Instant) {
        let lines = self.tail.lines();
        // After the reading, which a busy disk can hold up while the game writes on.
        self.take(lines, start.elapsed().as_secs_f64());
    }

    fn take(&mut self, lines: Vec<String>, now: f64) {
        for line in lines {
            let Some((columns, places)) = &self.columns else {
                // Two lines about the computer come first.
                let columns = Columns::new(&line);
                let found = (columns.find(&["fps"]), columns.find(&["frametime"]), columns.find(&["elapsed"]));
                if let (Some(fps), Some(time), Some(elapsed)) = found {
                    self.columns = Some((columns, [fps, time, elapsed]));
                }
                continue;
            };
            let cells = columns.split(&line).unwrap_or_default();
            if let [Some(Ok(fps)), Some(Ok(time)), Some(Ok(elapsed))] =
                places.map(|place| cells.get(place).map(|cell| cell.parse::<f64>()))
            {
                self.rows.push([fps, time, elapsed / 1e9]);
            }
        }
        if let Some([_, _, elapsed]) = self.rows.last() {
            self.began = self.began.min(now - elapsed);
        }
    }

    /// The log starts a second late. A game misses about as many frames there as it drew in the second after that.
    fn missed(&self) -> usize {
        let (Some(first), Some(last)) = (self.rows.first(), self.rows.last()) else { return 0 };
        let count = self.rows.iter().take_while(|row| row[2] - first[2] < 1.0).count();
        let seen = (last[2] - first[2]).clamp(0.001, 1.0);
        if count < 2 { count } else { (count as f64 / seen) as usize }
    }

    fn frames(&self) -> Vec<Frame> {
        // Old versions write microseconds. FPS times frame time tells which one it is.
        let mut products: Vec<f64> = self.rows.iter().map(|[fps, time, _]| fps * time).collect();
        let middle = super::stats::median(&mut products).unwrap_or_default();
        let unit = if middle > 30_000.0 { 1000.0 } else { 1.0 };
        self.rows
            .iter()
            .map(|[_, time, elapsed]| Frame { at: self.began.max(0.0) + elapsed, ms: time / unit })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_units_are_read_as_milliseconds() {
        for (time, unit) in [("16.5", "new"), ("16500", "old")] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("game.csv");
            let rows = format!("60,{time},5,500000000\n60,{time},5,516500000\n");
            std::fs::write(&path, format!("os,cpu\nLinux,Ryzen\nfps,frametime,cpu_load,elapsed\n{rows}")).unwrap();
            let mut log = Log::new(path);
            let lines = log.tail.lines();
            log.take(lines, 2.5165);
            let frames = log.frames();
            assert_eq!(frames.len(), 2);
            assert!((frames[0].ms - 16.5).abs() < 1e-9, "{unit}");
            assert!((frames[0].at - 2.5).abs() < 1e-9);
        }
    }
}
