//! Frame times from Intel's PresentMon, which reads them from Windows' own event tracing.
use super::frames::{Columns, Frame, FrameSource, Tail};
use crate::tools;
use anyhow::{Context as _, Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, PSID, WELL_KNOWN_SID_TYPE, WinBuiltinAdministratorsSid,
    WinBuiltinPerfLoggingUsersSid,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::BOOL;

/// One fixed name, so a session left behind by a killed playproof is replaced by the next one.
const SESSION: &str = "playproof";
const NO_WINDOW: u32 = 0x0800_0000;

pub struct PresentMon {
    program: PathBuf,
    folder: PathBuf,
    child: Option<Child>,
    rows: Rows,
    /// When the game started, in the milliseconds PresentMon uses.
    start: f64,
    game: HashSet<u32>,
}

impl PresentMon {
    /// Fails with the reason when this user may not trace, or PresentMon is not there.
    pub fn new(folder: &Path) -> Result<Self> {
        let Some(program) = tools::find("presentmon") else { bail!("PresentMon is not installed") };
        ensure!(
            in_group(WinBuiltinAdministratorsSid) || in_group(WinBuiltinPerfLoggingUsersSid),
            "PresentMon is installed, but Windows lets only administrators and members of the \"Performance Log \
             Users\" group use it, and you are neither here. Ask the owner of this computer if you want that"
        );
        Ok(Self {
            program,
            folder: folder.into(),
            child: None,
            rows: Rows::new(folder.join("presentmon.csv")),
            start: 0.0,
            game: HashSet::new(),
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.creation_flags(NO_WINDOW).args(["--session_name", SESSION]).stdin(Stdio::null());
        command
    }

    /// Ends the trace the clean way. A killed PresentMon would leave it running in Windows.
    fn stop(&mut self) -> Option<std::process::ExitStatus> {
        let mut child = self.child.take()?;
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let _ = tools::capture(self.command().arg("--terminate_existing_session"), Duration::from_secs(10));
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if let Ok(Some(status)) = child.try_wait() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        child.wait().ok()
    }
}

impl FrameSource for PresentMon {
    fn name(&self) -> &'static str {
        "presentmon"
    }

    fn prepare(&mut self, _game: &mut Command) -> Result<()> {
        // It starts before the game and watches every program, because a launcher may start the real game.
        // Other programs' rows are dropped while reading.
        let child = self
            .command()
            .args(["--stop_existing_session", "--output_stdout", "--no_console_stats", "--qpc_time_ms"])
            .args(["--no_track_display", "--no_track_gpu", "--no_track_input"])
            .stdout(File::create(self.folder.join("presentmon.csv"))?)
            .stderr(File::create(self.folder.join("presentmon.txt"))?)
            .spawn()
            .context("cannot start PresentMon")?;
        self.child = Some(child);
        Ok(())
    }

    fn started(&mut self, pid: u32) -> Result<()> {
        self.start = clock()?;
        self.game.insert(pid);
        Ok(())
    }

    fn joined(&mut self, pid: u32) {
        self.game.insert(pid);
    }

    fn seen(&mut self) -> Option<usize> {
        self.rows.read();
        Some(self.rows.of(&self.game).map_or(0, <[_]>::len))
    }

    fn finish(mut self: Box<Self>) -> Result<Vec<Frame>> {
        let status = self.stop();
        self.rows.read();
        let Some(rows) = self.rows.of(&self.game) else {
            let said = std::fs::read(self.folder.join("presentmon.txt")).unwrap_or_default();
            let said: Vec<u8> = said.into_iter().filter(|&byte| byte != 0).collect();
            let said = String::from_utf8_lossy(&said).split_whitespace().collect::<Vec<_>>().join(" ");
            match status {
                Some(status) if !status.success() => bail!("PresentMon stopped with {status}: {said}"),
                _ => bail!("PresentMon saw no frames from the game"),
            }
        };
        Ok(rows.iter().map(|&(at, ms)| Frame { at: (at - self.start) / 1000.0, ms }).filter(|f| f.at >= 0.0).collect())
    }
}

impl Drop for PresentMon {
    fn drop(&mut self) {
        self.stop();
    }
}

/// PresentMon's rows, grouped by program and by the picture (swap chain) they belong to.
struct Rows {
    tail: Tail,
    columns: Option<(Columns, [usize; 4])>,
    found: HashMap<(u32, String), Vec<(f64, f64)>>,
}

impl Rows {
    fn new(path: PathBuf) -> Self {
        Self { tail: Tail::new(path), columns: None, found: HashMap::new() }
    }

    fn read(&mut self) {
        for line in self.tail.lines() {
            let Some((columns, [pid, chain, at, ms])) = &self.columns else {
                let columns = Columns::new(&line);
                let all = [
                    columns.find(&["ProcessID"]),
                    columns.find(&["SwapChainAddress"]),
                    columns.find(&["CPUStartQPCTimeInMs", "CPUStartQPCTime"]),
                    columns.find(&["MsBetweenPresents", "FrameTime"]),
                ];
                if let [Some(pid), Some(chain), Some(at), Some(ms)] = all {
                    self.columns = Some((columns, [pid, chain, at, ms]));
                }
                continue;
            };
            let Some(cells) = columns.split(&line) else { continue };
            if let (Ok(pid), Ok(at), Ok(ms)) = (cells[*pid].parse(), cells[*at].parse(), cells[*ms].parse()) {
                self.found.entry((pid, cells[*chain].to_string())).or_default().push((at, ms));
            }
        }
    }

    /// The busiest picture of the game. Small extra ones (a splash screen, a tool window) do not count.
    fn of(&self, game: &HashSet<u32>) -> Option<&[(f64, f64)]> {
        let own = self.found.iter().filter(|((pid, _), _)| game.contains(pid));
        own.map(|(_, rows)| rows.as_slice()).max_by_key(|rows| rows.len())
    }
}

/// Now, in the milliseconds of Windows' performance counter.
fn clock() -> Result<f64> {
    let (mut now, mut per_second) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut now)?;
        QueryPerformanceFrequency(&mut per_second)?;
    }
    Ok(now as f64 * 1000.0 / per_second as f64)
}

/// Whether this process may act as a member of the group. An administrator who is not elevated may not.
fn in_group(group: WELL_KNOWN_SID_TYPE) -> bool {
    let (mut sid, mut size, mut member) = ([0u64; 9], 72, BOOL(0));
    let id = PSID(sid.as_mut_ptr().cast());
    unsafe {
        CreateWellKnownSid(group, None, Some(id), &mut size).is_ok()
            && CheckTokenMembership(None, id, &mut member).is_ok()
            && member.as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_the_game_are_kept_and_others_dropped() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("presentmon.csv");
        let text = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,\
                    TimeInMs,MsBetweenSimulationStart,MsBetweenPresents,MsInPresentAPI,MsRenderPresentLatency,\
                    CPUStartQPCTimeInMs\r\n\
                    dwm.exe,4,0x1,DXGI,1,0,1,0,16.6,0,0,1000\r\n\
                    game.exe,7,0x2,DXGI,0,0,1,0,8.0,0,0,1000.5\r\n\
                    game.exe,7,0x2,DXGI,0,0,1,0,8.5,0,0,1009\r\n\
                    game.exe,7,0x3,DXGI,0,0,1,0,99,0,0,1009\r\n";
        // As PresentMon writes it: two bytes per letter.
        std::fs::write(&path, text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()).unwrap();
        let mut rows = Rows::new(path);
        rows.read();
        assert_eq!(rows.of(&HashSet::from([7])).unwrap(), [(1000.5, 8.0), (1009.0, 8.5)]);
        assert!(rows.of(&HashSet::from([8])).is_none());
    }
}
