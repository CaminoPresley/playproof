//! Helper tools made by others: finding them, running them, and installing the ones we can.
use crate::{Context, Outcome};
use anyhow::{Context as _, Result, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(clap::Args)]
pub struct Args {
    /// Download and install these tools into playproof's own tools folder
    #[arg(long, value_name = "TOOL", num_args = 1..)]
    pub install: Vec<String>,
}

/// A program playproof can use. Each keeps its own licence and is only ever run as a separate program.
pub struct Tool {
    pub name: &'static str,
    /// What playproof can do once it is there.
    pub adds: &'static str,
    pub page: &'static str,
    /// Empty: works everywhere.
    systems: &'static [&'static str],
    /// How to install it by hand on Windows, macOS and Linux.
    by_hand: [&'static str; 3],
    releases: &'static [Release],
}

/// A pinned download: one program, or a zip that holds it.
struct Release {
    os: &'static str,
    arch: &'static str,
    url: &'static str,
    sha256: &'static str,
    /// The program's name inside the zip. Empty when the download is the program.
    program: &'static str,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "semgrep",
        adds: "Security checks for C#, C, Rust, JavaScript and TypeScript in `scan` (downloads its rules)",
        page: "https://semgrep.dev",
        systems: &[],
        by_hand: ["uv tool install semgrep", "brew install semgrep", "uv tool install semgrep"],
        releases: &[],
    },
    Tool {
        name: "clang-tidy",
        adds: "Bug, threading and speed checks for C++ in `scan` (needs compile_commands.json)",
        page: "https://clang.llvm.org/extra/clang-tidy/",
        systems: &[],
        by_hand: ["winget install LLVM.LLVM", "brew install llvm", "sudo apt install clang-tidy"],
        releases: &[],
    },
    Tool {
        name: "cppcheck",
        adds: "Memory and logic checks for C++ in `scan`, without building",
        page: "https://cppcheck.sourceforge.io",
        systems: &[],
        by_hand: ["winget install Cppcheck.Cppcheck", "brew install cppcheck", "sudo apt install cppcheck"],
        releases: &[],
    },
    Tool {
        name: "gdlint",
        adds: "Extra GDScript checks in `scan`",
        page: "https://github.com/Scony/godot-gdscript-toolkit",
        systems: &[],
        by_hand: ["uv tool install gdtoolkit"; 3],
        releases: &[],
    },
    Tool {
        name: "selene",
        adds: "Lua and Luau checks in `scan`",
        page: "https://github.com/Kampfkarren/selene",
        systems: &[],
        by_hand: ["cargo install selene", "brew install selene", "cargo install selene"],
        releases: &[
            Release {
                os: "windows",
                arch: "x86_64",
                url: "https://github.com/Kampfkarren/selene/releases/download/0.33.0/selene-0.33.0-windows.zip",
                sha256: "6f8f04a0958bc2a68ba7c2498db38395f31621c871d9a39a34d3d864e6b12795",
                program: "selene.exe",
            },
            Release {
                os: "linux",
                arch: "x86_64",
                url: "https://github.com/Kampfkarren/selene/releases/download/0.33.0/selene-0.33.0-linux.zip",
                sha256: "713a9c35758e51ca008a00f6fdc2bdfe36504a04212f06e63013fa5a6fe41168",
                program: "selene",
            },
        ],
    },
    Tool {
        name: "luau-analyze",
        adds: "Type and bug checks for Roblox Luau in `scan`",
        page: "https://github.com/luau-lang/luau",
        systems: &[],
        by_hand: [
            "download it from https://github.com/luau-lang/luau/releases",
            "brew install luau",
            "download it from https://github.com/luau-lang/luau/releases",
        ],
        releases: &[
            Release {
                os: "windows",
                arch: "x86_64",
                url: "https://github.com/luau-lang/luau/releases/download/0.751/luau-windows.zip",
                sha256: "07381c4c45006cbf4e26082729163ad89a7dea41430430c5dbb1322ab99e1752",
                program: "luau-analyze.exe",
            },
            Release {
                os: "linux",
                arch: "x86_64",
                url: "https://github.com/luau-lang/luau/releases/download/0.751/luau-ubuntu.zip",
                sha256: "5078ded062b0fbc9a9250974b4bcaa6cd10886c24ca4cefa75ef6ab6bd4af1e9",
                program: "luau-analyze",
            },
            Release {
                os: "macos",
                arch: "aarch64",
                url: "https://github.com/luau-lang/luau/releases/download/0.751/luau-macos.zip",
                sha256: "446153455a46a700fd7edecb3b73df98e773735d4fb8fee7bc50c6af308d7091",
                program: "luau-analyze",
            },
        ],
    },
    Tool {
        name: "eslint",
        adds: "JavaScript and TypeScript checks in `scan --deep` (it runs the game's own config)",
        page: "https://eslint.org",
        systems: &[],
        by_hand: ["npm install --global eslint"; 3],
        releases: &[],
    },
    Tool {
        name: "cargo-clippy",
        adds: "Rust checks in `scan --deep` (it builds the game)",
        page: "https://github.com/rust-lang/rust-clippy",
        systems: &[],
        by_hand: ["rustup component add clippy"; 3],
        releases: &[],
    },
    Tool {
        name: "dotnet",
        adds: "C# compiler checks in `scan --deep` (it builds the game), and runs ilspycmd",
        page: "https://dotnet.microsoft.com",
        systems: &[],
        by_hand: [
            "winget install Microsoft.DotNet.SDK.10",
            "brew install dotnet",
            "see https://learn.microsoft.com/dotnet/core/install/linux",
        ],
        releases: &[],
    },
    Tool {
        name: "uv",
        adds: "Runs OpenEvolve, which judges the changes in `improve`",
        page: "https://docs.astral.sh/uv/",
        systems: &[],
        by_hand: ["winget install astral-sh.uv", "brew install uv", "curl -LsSf https://astral.sh/uv/install.sh | sh"],
        releases: &[],
    },
    Tool {
        name: "presentmon",
        adds: "Exact frame times of any Windows game in `bench`, without changing the game",
        page: "https://github.com/GameTechDev/PresentMon",
        systems: &["windows"],
        by_hand: ["winget install Intel.PresentMon.Console", "", ""],
        releases: &[Release {
            os: "windows",
            arch: "x86_64",
            url: "https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe",
            sha256: "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a",
            program: "",
        }],
    },
    Tool {
        name: "clumsy",
        adds: "Lag and packet loss on Windows in `throttle`",
        page: "https://jagt.github.io/clumsy/",
        systems: &["windows"],
        by_hand: ["winget install jagt.clumsy", "", ""],
        releases: &[Release {
            os: "windows",
            arch: "x86_64",
            url: "https://github.com/jagt/clumsy/releases/download/0.3/clumsy-0.3-win64-a.zip",
            sha256: "f50dc734148815831c67d9fc2c246c22d421c53dcea51e26eee905b0b2806c27",
            program: "clumsy.exe",
        }],
    },
    Tool {
        name: "ilspycmd",
        adds: "Reads C# code back out of compiled Unity (Mono) and MonoGame games in `inspect`",
        page: "https://github.com/icsharpcode/ILSpy",
        systems: &[],
        by_hand: ["dotnet tool install --global ilspycmd"; 3],
        releases: &[],
    },
    Tool {
        name: "gdre_tools",
        adds: "Recovers scripts and scenes from compiled Godot games in `inspect`",
        page: "https://github.com/GDRETools/gdsdecomp",
        systems: &[],
        by_hand: ["download it from https://github.com/GDRETools/gdsdecomp/releases"; 3],
        releases: &[
            Release {
                os: "windows",
                arch: "x86_64",
                url: "https://github.com/GDRETools/gdsdecomp/releases/download/v2.7.4/GDRE_tools-v2.7.4-windows.zip",
                sha256: "af24c563eee501effb194d83595de64696c32547b2246034dbfb891a24bfa0ad",
                program: "gdre_tools.exe",
            },
            Release {
                os: "linux",
                arch: "x86_64",
                url: "https://github.com/GDRETools/gdsdecomp/releases/download/v2.7.4/GDRE_tools-v2.7.4-linux.zip",
                sha256: "3dc4f1244dda62e41e0c952ac00a69e60e07f3b0d5a211164806bf9d41a54758",
                program: "gdre_tools.x86_64",
            },
        ],
    },
    Tool {
        name: "cpp2il",
        adds: "Lists the code of compiled Unity (IL2CPP) games in `inspect`",
        page: "https://github.com/SamboyCoding/Cpp2IL",
        systems: &[],
        by_hand: ["download it from https://github.com/SamboyCoding/Cpp2IL/releases"; 3],
        releases: &[
            Release {
                os: "windows",
                arch: "x86_64",
                url: "https://github.com/SamboyCoding/Cpp2IL/releases/download/2022.1.0-pre-release.21/Cpp2IL-2022.1.0-pre-release.21-Windows.exe",
                sha256: "663fb432433b4371fd1ee0ebc321a8fff2a9aac5ac4230c843f9e03ddee4e04c",
                program: "",
            },
            Release {
                os: "linux",
                arch: "x86_64",
                url: "https://github.com/SamboyCoding/Cpp2IL/releases/download/2022.1.0-pre-release.21/Cpp2IL-2022.1.0-pre-release.21-Linux",
                sha256: "526998e593c52c029c5a6215c5c6c9f9d963706bfc409fc9ff80a95c4c500349",
                program: "",
            },
            Release {
                os: "macos",
                arch: "aarch64",
                url: "https://github.com/SamboyCoding/Cpp2IL/releases/download/2022.1.0-pre-release.21/Cpp2IL-2022.1.0-pre-release.21-OSX-ARM64",
                sha256: "6670ddb93f28d4e7f329251d2597d2abbc6ba23e46382f7ca7b5e437ec93606a",
                program: "",
            },
        ],
    },
    Tool {
        name: "godot",
        adds: "Runs and tests Godot games without the editor window in `bench` and `score`",
        page: "https://godotengine.org",
        systems: &[],
        by_hand: [
            "winget install GodotEngine.GodotEngine",
            "brew install godot",
            "see https://godotengine.org/download/linux/",
        ],
        releases: &[
            Release {
                os: "windows",
                arch: "x86_64",
                url: "https://github.com/godotengine/godot/releases/download/4.8-stable/Godot_v4.8-stable_win64.exe.zip",
                sha256: "a7e86c1dcbf8a1846f5f26c3d35a2bdd222459b5fc74c52f13f4422941e38001",
                program: "Godot_v4.8-stable_win64.exe",
            },
            Release {
                os: "linux",
                arch: "x86_64",
                url: "https://github.com/godotengine/godot/releases/download/4.8-stable/Godot_v4.8-stable_linux.x86_64.zip",
                sha256: "df6cc1aa1dab73ae61bfe9607a4cbcd8e9d8312f1c2792bc7234c2c3bb3b8893",
                program: "Godot_v4.8-stable_linux.x86_64",
            },
        ],
    },
];

impl Tool {
    pub fn named(name: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|tool| tool.name.eq_ignore_ascii_case(name))
    }

    /// The command or page that installs it on this computer.
    pub fn how_to_install(&self) -> String {
        if self.release().is_some() {
            return format!("playproof doctor --install {}", self.name);
        }
        self.by_hand[match OS {
            "windows" => 0,
            "macos" => 1,
            _ => 2,
        }]
        .into()
    }

    fn works_here(&self) -> bool {
        self.systems.is_empty() || self.systems.contains(&OS)
    }

    fn release(&self) -> Option<&'static Release> {
        // Windows on ARM runs x86-64 programs.
        let arch = if OS == "windows" { "x86_64" } else { ARCH };
        self.releases.iter().find(|release| release.os == OS && release.arch == arch)
    }
}

#[derive(Serialize)]
struct Doctor {
    /// Where `--install` puts tools.
    folder: PathBuf,
    tools: Vec<Status>,
}

#[derive(Serialize)]
struct Status {
    name: &'static str,
    adds: &'static str,
    /// Where it is, when it is installed.
    path: Option<PathBuf>,
    /// The command or page that installs it here. None when it does not exist for this system.
    install: Option<String>,
    page: &'static str,
}

pub fn run(args: Args, ctx: &Context) -> Result<Outcome> {
    let folder = home()?.join("tools");
    // Check every name first, so a typing mistake does not stop an install halfway.
    let wanted = args.install.iter().map(|name| {
        Tool::named(name).with_context(|| {
            let known: Vec<_> = TOOLS.iter().map(|tool| tool.name).collect();
            format!("unknown tool {name}. Known tools: {}", known.join(", "))
        })
    });
    for tool in wanted.collect::<Result<Vec<_>>>()? {
        install(tool, &folder, ctx)?;
    }
    let tools = TOOLS.iter().map(|tool| Status {
        name: tool.name,
        adds: tool.adds,
        path: find(tool.name),
        install: tool.works_here().then(|| tool.how_to_install()),
        page: tool.page,
    });
    ctx.print(&Doctor { folder, tools: tools.collect() }, text)?;
    Ok(Outcome::Good)
}

fn text(doctor: &Doctor) -> String {
    let mut out = String::new();
    for tool in &doctor.tools {
        let (mark, state) = match (&tool.path, &tool.install) {
            (Some(path), _) => ("yes", path.display().to_string()),
            (None, Some(how)) => ("no", format!("install: {how}")),
            (None, None) => ("-", "not made for this system".into()),
        };
        out += &format!("{mark:<4}{:<13} {}\n{:18}{state}\n", tool.name, tool.adds, "");
    }
    out + "\nEvery tool is optional. The built-in rules work without them."
}

fn install(tool: &Tool, tools: &Path, ctx: &Context) -> Result<()> {
    let Some(release) = tool.release() else {
        if !tool.works_here() {
            bail!("{} is not made for this system", tool.name);
        }
        bail!("playproof cannot install {} here. Install it with: {}", tool.name, tool.how_to_install());
    };
    std::fs::create_dir_all(tools).with_context(|| format!("cannot create {}", tools.display()))?;
    // A new folder each time, so nothing from elsewhere gets installed. It goes away when something fails.
    let work = tempfile::Builder::new().prefix(&format!(".{}-", tool.name)).tempdir_in(tools)?;
    let bytes = download(release, work.path(), ctx)?;
    unpack(tool.name, release, &bytes, work.path())?;
    let target = tools.join(tool.name);
    if target.exists() {
        std::fs::remove_dir_all(&target)
            .with_context(|| format!("cannot replace {}: is it running?", target.display()))?;
    }
    std::fs::rename(work.keep(), &target)?;
    ctx.note(format!("Installed {} in {}", tool.name, target.display()));
    Ok(())
}

/// Fetches with curl, which Windows, macOS and nearly every Linux already have.
fn download(release: &Release, work: &Path, ctx: &Context) -> Result<Vec<u8>> {
    ctx.note(format!("Downloading {}", release.url));
    let file = work.join("download");
    let output = capture(
        Command::new("curl")
            .args(["--fail", "--location", "--silent", "--show-error", "--proto", "=https", "--retry", "2"])
            .arg("--output")
            .arg(&file)
            .arg(release.url),
        Duration::from_secs(900),
    )?;
    if !output.success() {
        bail!("cannot download {}: {}", release.url, output.stderr.trim());
    }
    let bytes = std::fs::read(&file)?;
    std::fs::remove_file(&file)?;
    Ok(bytes)
}

/// Checks the download, then puts the program in `folder` as `<name>`.
fn unpack(name: &str, release: &Release, bytes: &[u8], folder: &Path) -> Result<()> {
    let hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    if hash != release.sha256 {
        bail!(
            "{} does not match its known checksum, so it was not installed (got {hash}, want {})",
            release.url,
            release.sha256
        );
    }
    std::fs::create_dir_all(folder)?;
    let program = folder.join(format!("{name}{EXE_SUFFIX}"));
    if release.program.is_empty() {
        std::fs::write(&program, bytes)?;
    } else {
        zip::ZipArchive::new(std::io::Cursor::new(bytes))?.extract(folder)?;
        let inside = folder.join(release.program);
        if inside != program {
            std::fs::rename(&inside, &program)
                .with_context(|| format!("{} is not in the download", release.program))?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The folder playproof lives in. It holds `extensions/` and `tools/`.
/// `PLAYPROOF_HOME`, else the folder above `bin/`, else the program's own folder.
pub fn home() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("PLAYPROOF_HOME") {
        return Ok(home.into());
    }
    let program = std::env::current_exe().context("cannot find playproof's own folder")?;
    let program = program.canonicalize().unwrap_or(program);
    let folder = program.parent().context("playproof has no folder")?;
    let home =
        if folder.file_name().is_some_and(|name| name == "bin") { folder.parent().unwrap_or(folder) } else { folder };
    Ok(plain(home.to_path_buf()))
}

/// Drops Windows' `\\?\` prefix, which many programs cannot read.
pub fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => rest.into(),
        _ => path,
    }
}

/// A path with forward slashes, as git and every report write it. Elsewhere a backslash is part of a name.
pub fn slashes(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) { path.replace('\\', "/") } else { path.into_owned() }
}

/// A file under `root`. None when it is missing, or when its name or a link on the way leads out.
pub fn inside(root: &Path, file: &Path) -> Option<PathBuf> {
    let path = root.join(file).canonicalize().ok()?;
    path.starts_with(root.canonicalize().ok()?).then(|| plain(path))
}

/// Finds a program: first in `tools/<name>/` of playproof's folder, then on PATH.
pub fn find(name: &str) -> Option<PathBuf> {
    let own = home().ok().and_then(|home| which::which_in(name, Some(home.join("tools").join(name)), ".").ok());
    own.or_else(|| which::which(name).ok())
}

pub struct Output {
    /// None when it ran out of time and was stopped.
    pub status: Option<ExitStatus>,
    pub stdout: String,
    pub stderr: String,
    pub time: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status.is_some_and(|status| status.success())
    }
}

/// Runs a program to its end, or stops it after `limit`. Reads both outputs, so a chatty program cannot block.
pub fn capture(command: &mut Command, limit: Duration) -> Result<Output> {
    let start = Instant::now();
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start {name}"))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() > limit {
            kill_tree(child.id());
            let _ = child.kill();
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let time = start.elapsed();
    Ok(Output { status, stdout: collect(out, &name)?, stderr: collect(err, &name)?, time })
}

/// More than any report a tool writes. Without a limit, a broken one would fill the memory.
const MOST: usize = 256 * 1024 * 1024;

/// What a program wrote so far, and a channel that closes when it is done.
type Pipe = (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);

fn drain(stream: Option<impl Read + Send + 'static>) -> Pipe {
    let (bytes, (open, closed)) = (Arc::new(Mutex::new(vec![])), std::sync::mpsc::channel());
    let pipe = (bytes.clone(), closed);
    std::thread::spawn(move || {
        let (_open, Some(mut stream), mut part) = (open, stream, [0; 8192]) else { return };
        while let Ok(size @ 1..) = stream.read(&mut part) {
            let mut bytes = bytes.lock().unwrap();
            // Read on past the limit: a full pipe would block the program.
            if bytes.len() <= MOST {
                bytes.extend_from_slice(&part[..size]);
            }
        }
    });
    pipe
}

/// Reads what arrived. A grandchild that keeps the pipe open gets two seconds, then is left behind.
fn collect((bytes, closed): Pipe, name: &str) -> Result<String> {
    let _ = closed.recv_timeout(Duration::from_secs(2));
    let bytes = std::mem::take(&mut *bytes.lock().unwrap());
    if bytes.len() > MOST {
        bail!("{name} wrote more than {} MB, which cannot be right", MOST >> 20);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Stops a program and everything it started.
pub fn kill_tree(pid: u32) {
    kill(&family(pid));
}

/// A process and everything it started, each with its start time.
pub fn family(pid: u32) -> Vec<(sysinfo::Pid, u64)> {
    let Ok(system) = sysinfo::System::new_all() else { return vec![] };
    let Some(first) = system.process(sysinfo::Pid::from_u32(pid)) else { return vec![] };
    let mut family = vec![(first.pid(), first.start_time())];
    let mut next = 0;
    while let Some(&(parent, born)) = family.get(next) {
        let children =
            system.processes().values().filter(|it| it.parent() == Some(parent) && it.thread_kind().is_none());
        // Windows uses the numbers of ended programs again. A child that is older than its parent belongs to someone else.
        let children = children.filter(|it| it.start_time() >= born).map(|it| (it.pid(), it.start_time()));
        let new: Vec<_> = children.filter(|child| !family.contains(child)).collect();
        family.extend(new);
        next += 1;
    }
    family
}

/// Stops these processes, but no new program that got the number of one that ended.
pub fn kill(family: &[(sysinfo::Pid, u64)]) {
    let Ok(system) = sysinfo::System::new_all() else { return };
    for (pid, born) in family {
        if let Some(process) = system.process(*pid).filter(|process| process.start_time() == *born) {
            process.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(name: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"program").unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn release(bytes: &[u8]) -> Release {
        let hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        Release { os: OS, arch: ARCH, url: "https://example.com", sha256: hash.leak(), program: "Tool_v1.bin" }
    }

    #[test]
    fn unpacks_a_zip_and_gives_the_program_its_plain_name() {
        let folder = tempfile::tempdir().unwrap();
        let bytes = zipped("Tool_v1.bin");
        unpack("tool", &release(&bytes), &bytes, folder.path()).unwrap();
        let program = which::which_in("tool", Some(folder.path()), ".").unwrap();
        assert_eq!(std::fs::read(program).unwrap(), b"program");
    }

    #[test]
    fn refuses_a_download_with_the_wrong_checksum_or_a_path_outside_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("inside");
        let bytes = zipped("Tool_v1.bin");
        assert!(unpack("tool", &release(b"other"), &bytes, &inside).is_err());
        let bytes = zipped("../Tool_v1.bin");
        assert!(unpack("tool", &release(&bytes), &bytes, &inside).is_err());
        assert!(!folder.path().join("Tool_v1.bin").exists());
    }

    #[test]
    fn every_tool_says_how_to_install_it() {
        for tool in TOOLS {
            assert!(
                tool.releases.iter().all(|r| r.sha256.len() == 64 && r.url.starts_with("https://")),
                "{}",
                tool.name
            );
            for (os, how) in ["windows", "macos", "linux"].iter().zip(tool.by_hand) {
                assert!(!how.is_empty() || !(tool.systems.is_empty() || tool.systems.contains(os)), "{}", tool.name);
            }
        }
        for name in ["presentmon", "clumsy", "ilspycmd", "gdre_tools", "cpp2il", "godot"] {
            assert!(Tool::named(name).is_some());
        }
    }
}
