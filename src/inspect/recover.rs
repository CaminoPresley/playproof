//! Turns compiled code back into something a scan can read, with tools made by others.
use super::archive;
use super::files::{base, read_part};
use super::identify::{Code, Identity, is_library};
use crate::scan::Skipped;
use crate::{Context, tools};
use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const LONGEST: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    /// The game ships its source, and this is it.
    Original,
    /// Decompiled: it does the same, but does not look the same.
    NearOriginal,
    /// Only names and declarations.
    NamesAndStructure,
    None,
}

impl Trust {
    pub fn why(self) -> &'static str {
        match self {
            Self::Original => {
                "These are the files the game ships. They may have been shortened (minified) or joined, so lines can \
                 differ from the developer's source."
            }
            Self::NearOriginal => {
                "Decompiled code does the same as the original. Comments, some names, the layout and line numbers are \
                 not the original ones, and some findings can come from the decompiler: check each against the real \
                 source."
            }
            Self::NamesAndStructure => {
                "Only names, fields and method declarations. What the methods do is machine code and was not \
                 recovered, so finding nothing here does not mean there are no bugs."
            }
            Self::None => "No code was recovered, so nothing was scanned.",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Recovered {
    pub folder: PathBuf,
    pub files: usize,
    /// The programs that did it.
    pub tools: Vec<String>,
}

/// What recovering would give, before it is tried.
pub fn expected(code: &Code) -> (Trust, Vec<&'static str>) {
    match code {
        Code::Assemblies(_) | Code::Bundle(_) => (Trust::NearOriginal, vec!["ilspycmd"]),
        Code::Pck(_, own) if own.is_empty() => (Trust::NearOriginal, vec!["gdre_tools"]),
        Code::Pck(..) => (Trust::NearOriginal, vec!["gdre_tools", "ilspycmd"]),
        Code::Il2cpp { .. } => (Trust::NamesAndStructure, vec!["cpp2il"]),
        Code::Zip(_) | Code::Asar(_) | Code::Folder(_) => (Trust::Original, vec![]),
        Code::Nothing(_) => (Trust::None, vec![]),
    }
}

/// Puts what can be recovered into `folder`. What did not work is added to `skipped`.
pub fn recover(
    found: &Identity,
    folder: &Path,
    skipped: &mut Vec<Skipped>,
    ctx: &Context,
) -> Result<Option<Recovered>> {
    let mut used = vec![];
    let mut attempt = |tool: &str, what: String, work: &mut dyn FnMut(&Path) -> Result<()>| {
        let result = tools::find(tool)
            .with_context(|| {
                let how = tools::Tool::named(tool).map_or_else(String::new, |tool| tool.how_to_install());
                format!("{tool} is not installed. Install it with: {how}")
            })
            .and_then(|program| {
                ctx.note(format!("{tool}: recovering {what}"));
                work(&program)
            });
        match result {
            Ok(()) if !used.iter().any(|one| one == tool) => used.push(tool.to_string()),
            Ok(()) => {}
            Err(error) => skipped.push(Skipped { what, why: format!("{error:#}") }),
        }
    };
    match &found.code {
        Code::Assemblies(own) => {
            for library in own {
                attempt("ilspycmd", name(library), &mut |program| decompile(program, library, folder));
            }
        }
        Code::Bundle(bundle) => attempt("ilspycmd", name(bundle), &mut |program| {
            // Unpacked outside the folder, which then holds only the game's own code.
            let unpacked = Scratch::beside(folder)?;
            let mut command = Command::new(program);
            command.args(["--disable-updatecheck", "--dump-package", "-o"]).arg(&unpacked.0).arg(bundle);
            start(command, &unpacked.0)?;
            let mut done = 0;
            for entry in std::fs::read_dir(&unpacked.0)? {
                let library = entry?.path();
                let stem = library.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let own = library.extension().is_some_and(|it| it == "dll") && !is_library(&stem);
                if own && super::formats::pe(&library).is_some_and(|pe| pe.managed) {
                    decompile(program, &library, folder)?;
                    done += 1;
                }
            }
            ensure!(done > 0, "no library of the game itself was inside");
            Ok(())
        }),
        Code::Pck(package, own) => {
            attempt("gdre_tools", name(package), &mut |program| {
                let mut command = Command::new(program);
                command.args(["--headless", "--scripts-only"]);
                command.arg(joined("--recover=", package)).arg(joined("--output=", folder));
                start(command, folder)
            });
            for library in own {
                attempt("ilspycmd", name(library), &mut |program| decompile(program, library, folder));
            }
        }
        Code::Il2cpp { binary, metadata } => attempt("cpp2il", name(binary), &mut |program| {
            let version = found.version.as_deref().context("Cpp2IL needs the Unity version, and it was not found")?;
            let mut command = Command::new(program);
            command.arg("--force-binary-path").arg(binary).arg("--force-metadata-path").arg(metadata);
            command.args(["--force-unity-version", version, "--output-as", "diffable-cs", "--output-to"]).arg(folder);
            start(command, folder)?;
            keep_own(&folder.join("DiffableCs"))
        }),
        Code::Zip(archive) => unpack(archive::unzip(archive, folder), archive, skipped),
        Code::Asar(archive) => unpack(archive::unasar(archive, folder), archive, skipped),
        Code::Folder(source) => unpack(archive::copy(source, folder), source, skipped),
        Code::Nothing(why) => skipped.push(Skipped { what: "recovering code".into(), why: (*why).into() }),
    }
    let files = tidy(folder, skipped);
    if files == 0 && skipped.is_empty() {
        let why = "only code of the engine and of other libraries was found, none of the game itself";
        skipped.push(Skipped { what: "recovering code".into(), why: why.into() });
    }
    Ok((files > 0).then(|| Recovered { folder: folder.into(), files, tools: used }))
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn joined(option: &str, path: &Path) -> std::ffi::OsString {
    let mut text = std::ffi::OsString::from(option);
    text.push(path);
    text
}

fn unpack(result: Result<Vec<String>>, from: &Path, skipped: &mut Vec<Skipped>) {
    match result {
        Ok(left_out) => skipped.extend(left_out.into_iter().map(|what| Skipped {
            what,
            why: "it is damaged, or bigger than 32 MB, which is data and not code somebody wrote".into(),
        })),
        Err(error) => skipped.push(Skipped { what: name(from), why: format!("{error:#}") }),
    }
}

/// Runs a tool to its end. `folder` is where it runs: some load add-ons from there, so it is never the game's folder.
fn start(mut command: Command, folder: &Path) -> Result<()> {
    command.current_dir(folder).env("DOTNET_ROLL_FORWARD", "Major").env("NO_COLOR", "1");
    let output = tools::capture(&mut command, LONGEST)?;
    ensure!(output.status.is_some(), "stopped after {} minutes", LONGEST.as_secs() / 60);
    let said = [output.stdout.as_str(), output.stderr.as_str()].join("\n");
    let lines: Vec<&str> = said.lines().filter(|line| !line.trim().is_empty()).collect();
    ensure!(output.success(), "it failed:\n{}", lines[lines.len().saturating_sub(8)..].join("\n"));
    Ok(())
}

fn decompile(program: &Path, library: &Path, folder: &Path) -> Result<()> {
    let goal = folder.join(library.file_stem().context("the library has no name")?);
    std::fs::create_dir_all(&goal)?;
    let mut command = Command::new(program);
    command.args(["--disable-updatecheck", "--project", "-o"]).arg(&goal).arg(library);
    start(command, folder)
}

/// Deletes what Cpp2IL wrote for Unity's and other people's libraries.
fn keep_own(folder: &Path) -> Result<()> {
    for entry in std::fs::read_dir(folder).context("Cpp2IL wrote no code")? {
        let entry = entry?;
        if is_library(&entry.file_name().to_string_lossy()) {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Counts the recovered source files, and removes Lua and JavaScript that is really bytecode.
fn tidy(folder: &Path, skipped: &mut Vec<Skipped>) -> usize {
    const CODE: [&str; 11] = ["cs", "gd", "lua", "moon", "js", "mjs", "cjs", "jsx", "ts", "tsx", "html"];
    let (mut files, mut bytecode) = (0, 0);
    for entry in ignore::WalkBuilder::new(folder).standard_filters(false).hidden(true).build().flatten() {
        let path = entry.path();
        let ending = path.extension().unwrap_or_default().to_string_lossy().into_owned();
        if !path.is_file() || !CODE.contains(&ending.as_str()) {
            continue;
        }
        // Lua and LuaJIT bytecode both start with an escape character.
        if read_part(path, 0, 1).is_some_and(|start| start == [0x1b]) && std::fs::remove_file(path).is_ok() {
            bytecode += 1;
        // Cpp2IL writes one such file for every library, with nothing in it.
        } else if base(&tools::slashes(path)) != "_Module_.cs" {
            files += 1;
        }
    }
    if bytecode > 0 {
        let why = "they are compiled to bytecode, and playproof has no tool for that".into();
        skipped.push(Skipped { what: format!("{bytecode} files"), why });
    }
    files
}

/// A folder that is deleted when it is no longer needed.
struct Scratch(PathBuf);

impl Scratch {
    fn beside(folder: &Path) -> Result<Self> {
        let mut path = folder.as_os_str().to_owned();
        path.push(format!(".unpacked-{}", std::process::id()));
        std::fs::create_dir(&path).context("cannot make a folder to unpack into")?;
        Ok(Self(path.into()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
