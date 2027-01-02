//! Other people's scanners, run as separate programs when they are installed.
//!
//! A game can come from a stranger, so nothing here may run its code unless `--deep` was given. Some scanners run code
//! from their own config file, so each one is started in a way that ignores such files.
use super::language::Lang;
use super::{Options, Skipped, sarif};
use crate::project::{Engine, Project};
use crate::report::{Category, Finding, Severity};
use crate::tools::{self, Output, Tool};
use anyhow::{Context as _, Result, bail};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

struct Helper {
    tool: &'static str,
    reads: &'static [Lang],
    /// It builds the game, or loads code from its folder.
    deep: bool,
    /// Why it has nothing to do here, if so.
    useless: fn(&Project) -> Option<&'static str>,
    run: fn(&Job) -> Result<Vec<Finding>>,
}

struct Job<'a> {
    project: &'a Project,
    program: PathBuf,
    /// Files this helper reads, from the project folder.
    files: Vec<&'a str>,
    langs: HashSet<Lang>,
    /// What it could not check, although it ran.
    left_out: Mutex<Vec<Skipped>>,
}

const JS: &[Lang] = &[Lang::JavaScript, Lang::TypeScript, Lang::Tsx];

const HELPERS: &[Helper] = &[
    Helper {
        tool: "semgrep",
        reads: &[Lang::CSharp, Lang::Cpp, Lang::Rust, Lang::JavaScript, Lang::TypeScript, Lang::Tsx],
        deep: false,
        useless: |_| None,
        run: semgrep,
    },
    Helper { tool: "clang-tidy", reads: &[Lang::Cpp], deep: false, useless: no_build_list, run: clang_tidy },
    Helper {
        tool: "cppcheck",
        reads: &[Lang::Cpp],
        deep: false,
        useless: |project| {
            (project.engine == Engine::Unreal)
                .then_some("it does not understand Unreal's macros, and reports false alarms")
        },
        run: cppcheck,
    },
    Helper { tool: "gdlint", reads: &[Lang::GDScript], deep: false, useless: |_| None, run: gdlint },
    Helper { tool: "selene", reads: &[Lang::Lua], deep: false, useless: |_| None, run: selene },
    Helper {
        tool: "luau-analyze",
        reads: &[Lang::Lua],
        deep: false,
        useless: |project| (project.engine != Engine::Roblox).then_some("it only reads Roblox's Luau"),
        run: luau,
    },
    Helper { tool: "eslint", reads: JS, deep: true, useless: no_eslint_config, run: eslint },
    Helper {
        tool: "cargo-clippy",
        reads: &[Lang::Rust],
        deep: true,
        useless: |project| (!project.root.join("Cargo.toml").exists()).then_some("there is no Cargo.toml at the top"),
        run: clippy,
    },
    Helper { tool: "dotnet", reads: &[Lang::CSharp], deep: true, useless: no_solution, run: dotnet },
];

/// Runs every helper that fits the game's languages, all at the same time.
pub fn run(project: &Project, code: &[(String, Lang)], options: &Options) -> (Vec<Finding>, Vec<Skipped>) {
    let (mut findings, mut skipped) = (vec![], vec![]);
    std::thread::scope(|scope| {
        let mut running = vec![];
        for helper in HELPERS {
            let fits: Vec<_> = code.iter().filter(|(_, lang)| helper.reads.contains(lang)).collect();
            if fits.is_empty() {
                continue;
            }
            let mut skip = |why: String| skipped.push(Skipped::new(helper.tool, why));
            if let Some(why) = (helper.useless)(project) {
                skip(why.into());
            } else if helper.deep && !options.deep {
                skip("it runs code from the game's folder, so it only runs with --deep".into());
            } else if let Some(program) = tools::find(helper.tool) {
                let files = fits.iter().map(|(file, _)| file.as_str()).collect();
                let langs = fits.iter().map(|(_, lang)| *lang).collect();
                let job = Job { project, program, files, langs, left_out: Mutex::default() };
                let run = move || -> Result<_> {
                    let found = (helper.run)(&job)?;
                    Ok((found, job.left_out.into_inner().unwrap_or_default()))
                };
                running.push((helper.tool, scope.spawn(run)));
            } else {
                let how = Tool::named(helper.tool).map(Tool::how_to_install).unwrap_or_default();
                skip(format!("not installed (optional). Install: {how}"));
            }
        }
        for (tool, thread) in running {
            match thread.join() {
                Ok(Ok((found, left_out))) => {
                    findings.extend(found);
                    skipped.extend(left_out);
                }
                Ok(Err(error)) => skipped.push(Skipped::new(tool, format!("it failed: {error:#}"))),
                Err(_) => skipped.push(Skipped::new(tool, "it failed: playproof could not read it")),
            }
        }
    });
    // Helpers also look at files we left out, such as libraries.
    let known: HashSet<&str> = code.iter().map(|(file, _)| file.as_str()).collect();
    findings.retain(|finding| known.contains(finding.file.as_str()));
    (findings, skipped)
}

impl Job<'_> {
    /// Runs the helper on all files, in parts when the command line would get too long.
    fn on_files(&self, folder: &Path, prepare: impl Fn(&mut Command), good: &[i32]) -> Result<Vec<Output>> {
        let mut parts = vec![vec![]];
        let mut length = 0;
        for file in &self.files {
            let path = self.project.root.join(file);
            length += path.as_os_str().len() + 3;
            if length > 20_000 {
                length = 0;
                parts.push(vec![]);
            }
            parts.last_mut().expect("there is always one").push(path);
        }
        let run = |part: Vec<PathBuf>| {
            let mut command = self.command(folder);
            prepare(&mut command);
            finish(command.args(part), 600, good)
        };
        parts.into_iter().map(run).collect()
    }

    fn leave_out(&self, files: Vec<String>, why: &str) {
        if !files.is_empty() {
            let what = self.program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let why = format!("{} file(s): {}. {why}", files.len(), crate::score::names(files.iter().cloned()));
            self.left_out.lock().unwrap_or_else(PoisonError::into_inner).push(Skipped { what, why, files });
        }
    }

    fn command(&self, folder: &Path) -> Command {
        let mut command = Command::new(&self.program);
        // Git can run a program named in a repository's own config.
        command
            .current_dir(folder)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
            .env("GIT_CONFIG_VALUE_0", "false")
            .env("PYTHONUTF8", "1");
        command
    }

    fn finding(
        &self,
        rule: &str,
        severity: Severity,
        message: &str,
        file: &str,
        line: usize,
        column: usize,
    ) -> Finding {
        let path = self.project.root.join(file.trim_start_matches("./"));
        Finding {
            rule: rule.into(),
            category: sarif::guess(&format!("{rule} {message}")),
            severity,
            message: message.trim().into(),
            help: None,
            file: self.project.relative(&path),
            line,
            column,
            snippet: String::new(),
            source: self.program.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            id: String::new(),
        }
    }

    /// Reads lines such as `a.cpp:3:7: warning: text [rule]`.
    fn lines<'t>(&'t self, text: &'t str, pattern: &str) -> impl Iterator<Item = regex::Captures<'t>> + 't {
        let pattern = Regex::new(pattern).expect("a fixed pattern");
        text.lines().filter_map(move |line| pattern.captures(line.trim_end())).collect::<Vec<_>>().into_iter()
    }
}

/// Runs a command to its end. `good` are the exit codes that mean it worked.
fn finish(command: &mut Command, seconds: u64, good: &[i32]) -> Result<Output> {
    let output = tools::capture(command, Duration::from_secs(seconds))?;
    let Some(status) = output.status else { bail!("it took longer than {} minutes", seconds / 60) };
    if !status.code().is_some_and(|code| good.contains(&code)) {
        let said = if output.stderr.trim().is_empty() { &output.stdout } else { &output.stderr };
        let last: Vec<_> = said.lines().filter(|line| !line.trim().is_empty()).collect();
        bail!("{}", last[last.len().saturating_sub(3)..].join(" ").chars().take(400).collect::<String>());
    }
    Ok(output)
}

fn number(found: &regex::Captures, index: usize) -> usize {
    found.get(index).and_then(|text| text.as_str().parse().ok()).unwrap_or(0)
}

fn semgrep(job: &Job) -> Result<Vec<Finding>> {
    let packs = [
        (Lang::CSharp, "p/csharp"),
        (Lang::Cpp, "p/c"),
        (Lang::Rust, "p/rust"),
        (Lang::JavaScript, "p/javascript"),
        (Lang::TypeScript, "p/typescript"),
        (Lang::Tsx, "p/typescript"),
    ];
    let packs: Vec<_> = packs.iter().filter(|(lang, _)| job.langs.contains(lang)).collect();
    let prepare = |command: &mut Command| {
        command.args(["scan", "--sarif", "--quiet", "--metrics=off", "--disable-version-check", "--no-git-ignore"]);
        packs.iter().for_each(|(_, pack)| {
            command.args(["--config", pack]);
        });
        command.arg("--");
    };
    let mut findings = vec![];
    for output in job.on_files(&job.project.root, prepare, &[0, 1])? {
        findings.extend(sarif::read(&output.stdout, "semgrep", job.project)?);
    }
    // Its lowest level means "look at this yourself", such as every `unsafe` block.
    findings.retain(|finding| finding.severity > Severity::Low);
    for finding in &mut findings {
        finding.source = "semgrep".into();
        // It repeats the message, with an advertisement.
        finding.help = None;
    }
    Ok(findings)
}

const BUILD_LISTS: [&str; 3] = ["compile_commands.json", "build/compile_commands.json", "out/compile_commands.json"];

fn no_build_list(project: &Project) -> Option<&'static str> {
    (!BUILD_LISTS.iter().any(|name| project.root.join(name).exists()))
        .then_some("it needs compile_commands.json, which CMake writes with -DCMAKE_EXPORT_COMPILE_COMMANDS=ON")
}

fn clang_tidy(job: &Job) -> Result<Vec<Finding>> {
    let folder = tempfile::tempdir()?;
    let known = safe_build_list(job.project, folder.path())?;
    let files: Vec<_> = job.files.iter().copied().filter(|file| known.contains(*file)).collect();
    if files.is_empty() {
        bail!("compile_commands.json names none of the game's files in a way playproof can read");
    }
    // Headers are read along with the files that include them.
    let header =
        |file: &str| [".h", ".hpp", ".hh", ".hxx", ".inl"].iter().any(|end| file.to_lowercase().ends_with(end));
    let unread: Vec<String> =
        job.files.iter().filter(|file| !known.contains(**file) && !header(file)).map(|file| file.to_string()).collect();
    job.leave_out(unread, "compile_commands.json does not say how to build them, or not in a way playproof can read");
    let (outer, project, program, langs) = (job, job.project, job.program.clone(), job.langs.clone());
    let job = Job { project, program, files, langs, left_out: Mutex::default() };
    let checks = "-*,bugprone-*,concurrency-*,performance-*,clang-analyzer-*,-bugprone-easily-swappable-parameters,\
        -bugprone-narrowing-conversions,-bugprone-implicit-widening-of-multiplication-result,-bugprone-exception-escape,\
        -bugprone-reserved-identifier,-performance-enum-size,-performance-avoid-endl";
    let prepare = |command: &mut Command| {
        // `--config` also keeps clang-tidy from reading the game's .clang-tidy.
        command.arg("--quiet").arg("--config={}").arg(format!("--checks={checks}"));
        command.arg("-p").arg(folder.path());
    };
    let mut findings = vec![];
    let mut broken = BTreeSet::new();
    for output in job.on_files(&job.project.root, prepare, &[0, 1])? {
        broken.extend(not_compiled(&job, &format!("{}\n{}", output.stdout, output.stderr)));
        for found in job.lines(&output.stdout, r"^(.+?):(\d+):(\d+): warning: (.+) \[([\w.,-]+)\]$") {
            let rule = found[5].split(',').next().unwrap_or_default();
            if rule.starts_with("clang-diagnostic") {
                continue;
            }
            let severity = if rule.starts_with("performance") { Severity::Low } else { Severity::Medium };
            findings.push(job.finding(rule, severity, &found[4], &found[1], number(&found, 2), number(&found, 3)));
        }
    }
    outer.leave_out(broken.into_iter().collect(), "they do not compile here, so not all of them was checked");
    Ok(findings)
}

/// Files that clang-tidy could not read to the end, and those with the errors.
fn not_compiled(job: &Job, text: &str) -> Vec<String> {
    let name = |path: &str| job.project.relative(&job.project.root.join(path.trim_start_matches("./")));
    let errors = job.lines(text, r"^(.+?):\d+:\d+: (?:fatal )?error: .+\[clang-diagnostic-[\w.,-]+\]$");
    let files = job.lines(text, r"^Error while processing (.+?)\.?$");
    errors.chain(files).map(|found| name(&found[1])).collect()
}

/// Writes the game's compile_commands.json into `folder`, with harmless options only. Returns the files it names.
fn safe_build_list(project: &Project, folder: &Path) -> Result<HashSet<String>> {
    let list = BUILD_LISTS.iter().map(|name| project.root.join(name)).find(|path| path.exists());
    let text = std::fs::read_to_string(list.context("compile_commands.json is gone")?)?;
    let entries: Vec<Value> = serde_json::from_str(&text).context("compile_commands.json is not valid")?;
    let entries: Vec<Value> = entries.iter().filter_map(harmless).collect();
    std::fs::write(folder.join("compile_commands.json"), serde_json::to_vec(&entries)?)?;
    let name = |entry: &Value| {
        let file = Path::new(entry["directory"].as_str().unwrap_or_default()).join(entry["file"].as_str()?);
        Some(project.relative(&tools::plain(file.canonicalize().ok()?)))
    };
    Ok(entries.iter().filter_map(name).collect())
}

/// An entry of compile_commands.json with only the options that say how to read the code. Others can load a compiler
/// plugin, which is a program, and scanning must not run the game's programs.
fn harmless(entry: &Value) -> Option<Value> {
    let words: Vec<String> = match (&entry["arguments"], entry["command"].as_str()) {
        (Value::Array(words), _) => words.iter().filter_map(|word| Some(word.as_str()?.to_owned())).collect(),
        (_, Some(line)) if cfg!(windows) => winsplit::split(line),
        (_, Some(line)) => shlex::split(line)?,
        _ => return None,
    };
    // An argument file holds the options that matter, and may hold others.
    if words.iter().any(|word| word.starts_with('@')) {
        return None;
    }
    let (compiler, words) = words.split_first()?;
    let compiler = Path::new(compiler).file_name()?.to_str()?;
    let file = entry["file"].as_str().filter(|file| !file.starts_with(['-', '@']))?;
    let microsoft = compiler.to_lowercase().starts_with("cl") && !compiler.to_lowercase().starts_with("clang")
        || compiler.to_lowercase().starts_with("clang-cl");
    // These stand alone, or right before their value.
    let pairs = ["-I", "-D", "-U", "-isystem", "-iquote", "-idirafter", "-include", "-x", "-isysroot", "-target"];
    let starts =
        ["-std=", "--std=", "--target=", "--sysroot=", "-stdlib=", "-march=", "-msse", "-mavx", "-m32", "-m64"];
    let flags =
        ["-fno-exceptions", "-fno-rtti", "-fms-extensions", "-fshort-wchar", "-fsigned-char", "-funsigned-char"];
    let (cl_pairs, cl_starts) =
        (["/I", "/D", "/U", "/FI", "/external:I"], ["/std:", "/Zc:", "/EH", "/GR", "/permissive"]);
    let (mut kept, mut words) = (vec![compiler.to_string()], words.iter());
    while let Some(word) = words.next() {
        // Microsoft's compiler takes both signs.
        let slashed = word.strip_prefix('-').filter(|_| microsoft).map(|rest| format!("/{rest}"));
        let slashed = slashed.as_deref().unwrap_or(word);
        if pairs.contains(&word.as_str()) || microsoft && cl_pairs.contains(&slashed) {
            kept.extend([word.clone(), words.next()?.clone()]);
        } else if pairs.iter().chain(&starts).any(|start| word.starts_with(start))
            || flags.contains(&word.as_str())
            || microsoft && cl_pairs.iter().chain(&cl_starts).any(|start| slashed.starts_with(start))
        {
            kept.push(word.clone());
        }
    }
    kept.extend(["-c".into(), file.into()]);
    Some(serde_json::json!({ "directory": entry["directory"], "file": file, "arguments": kept }))
}

fn cppcheck(job: &Job) -> Result<Vec<Finding>> {
    let prepare = |command: &mut Command| {
        command.args(["--quiet", "--enable=warning,performance", "--max-configs=4"]);
        command.arg("--template={file}\t{line}\t{column}\t{severity}\t{id}\t{message}");
    };
    // These say that cppcheck could not read something, not that the game is wrong.
    let about_itself =
        ["unknownMacro", "syntaxError", "internalAstError", "preprocessorErrorDirective", "toomanyconfigs"];
    let mut findings = vec![];
    for output in job.on_files(&job.project.root, prepare, &[0])? {
        for found in job.lines(&output.stderr, r"^([^\t]+)\t(\d+)\t(\d+)\t(\w+)\t(\w+)\t(.+)$") {
            let severity = match &found[4] {
                "error" => Severity::High,
                "warning" => Severity::Medium,
                _ => Severity::Low,
            };
            if about_itself.contains(&&found[5]) || &found[4] == "information" {
                continue;
            }
            let mut finding =
                job.finding(&found[5], severity, &found[6], &found[1], number(&found, 2), number(&found, 3));
            if &found[4] == "performance" {
                finding.category = Category::Performance;
            }
            findings.push(finding);
        }
    }
    Ok(findings)
}

fn gdlint(job: &Job) -> Result<Vec<Finding>> {
    // The rest of its rules are about style.
    let useful = ["expression-not-assigned", "duplicated-load", "comparison-with-itself"];
    // Its config file can hold code that runs when it is read, so it must not see the game's.
    let folder = tempfile::tempdir()?;
    let outputs = job.on_files(folder.path(), |_| {}, &[0, 1])?;
    let mut findings = vec![];
    for output in outputs {
        let text = format!("{}\n{}", output.stdout, output.stderr);
        for found in job.lines(&text, r"^(.+?):(\d+): Error: (.+) \(([\w-]+)\)$") {
            if useful.contains(&&found[4]) {
                let mut finding = job.finding(&found[4], Severity::Low, &found[3], &found[1], number(&found, 2), 0);
                if &found[4] == "duplicated-load" {
                    finding.category = Category::Performance;
                }
                findings.push(finding);
            }
        }
    }
    Ok(findings)
}

fn selene(job: &Job) -> Result<Vec<Finding>> {
    // Style, or names that selene only knows with the right library description.
    let noise = [
        "unused_variable",
        "shadowing",
        "empty_if",
        "empty_loop",
        "undefined_variable",
        "unscoped_variables",
        "multiple_statements",
        "deprecated",
        "mixed_table",
        "manual_table_clone",
        "global_usage",
        "incorrect_standard_library_use",
        "parenthese_conditions",
        "parse_error",
    ];
    let folder = tempfile::tempdir()?;
    let config = folder.path().join("selene.toml");
    std::fs::write(&config, if job.project.engine == Engine::Roblox { "std = \"roblox\"" } else { "std = \"lua51\"" })?;
    let prepare = |command: &mut Command| {
        command.arg("--display-style=json2").arg("--config").arg(&config);
    };
    let outputs = job.on_files(folder.path(), prepare, &[0, 1])?;
    let mut findings = vec![];
    for output in outputs {
        for line in output.stdout.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
            let (Some(code), Some(message)) = (line["code"].as_str(), line["message"].as_str()) else { continue };
            if noise.contains(&code) {
                continue;
            }
            let (place, high) = (&line["primary_label"], line["severity"] == "Error");
            let at = |key: &str| place["span"][key].as_u64().unwrap_or(0) as usize + 1;
            let severity = if high { Severity::Medium } else { Severity::Low };
            let file = place["filename"].as_str().unwrap_or_default();
            findings.push(job.finding(code, severity, message, file, at("start_line"), at("start_column")));
        }
    }
    Ok(findings)
}

fn luau(job: &Job) -> Result<Vec<Finding>> {
    // Without Roblox's type files it does not know `game`, so its type errors mean nothing here.
    let noise = Regex::new(
        r"^(TypeError|SyntaxError|\w*Unused|Deprecated\w*|Unknown\w*|LocalShadow|GlobalUsedAsLocal|SameLineStatement|MultiLineStatement|CommentDirective|\w*Native\w*)$",
    )?;
    let folder = tempfile::tempdir()?;
    // It looks for settings beside each file and in every folder above.
    let config = |name: &OsStr| name.eq_ignore_ascii_case(".config.luau");
    let mut found = job.project.root.ancestors().any(|folder| folder.join(".config.luau").exists());
    for entry in ignore::WalkBuilder::new(&job.project.root).standard_filters(false).build() {
        found |= config(entry.context("cannot look for .config.luau everywhere")?.file_name());
    }
    if found {
        bail!("there is a .config.luau, which is code that would run");
    }
    let outputs = job.on_files(folder.path(), |_| {}, &[0, 1])?;
    let mut findings = vec![];
    for output in outputs {
        let text = format!("{}\n{}", output.stdout, output.stderr);
        for found in job.lines(&text, r"^(.+?)\((\d+),(\d+)\): (\w+): (.+)$") {
            if !noise.is_match(&found[4]) {
                let place = (number(&found, 2), number(&found, 3));
                findings.push(job.finding(&found[4], Severity::Medium, &found[5], &found[1], place.0, place.1));
            }
        }
    }
    Ok(findings)
}

fn no_eslint_config(project: &Project) -> Option<&'static str> {
    let names = ["js", "mjs", "cjs", "ts", "mts", "cts"].map(|end| format!("eslint.config.{end}"));
    (!names.iter().any(|name| project.root.join(name).exists())).then_some("the game has no eslint.config file")
}

fn eslint(job: &Job) -> Result<Vec<Finding>> {
    let mut command = job.command(&job.project.root);
    let output = finish(command.args(["--format", "json", "."]), 600, &[0, 1])?;
    let files: Vec<Value> = serde_json::from_str(&output.stdout).context("it did not write JSON")?;
    let mut findings = vec![];
    for file in &files {
        for found in file["messages"].as_array().into_iter().flatten() {
            let Some(rule) = found["ruleId"].as_str() else { continue };
            let severity = if found["severity"] == 2 { Severity::Medium } else { Severity::Low };
            let at = |key: &str| found[key].as_u64().unwrap_or(0) as usize;
            let (message, path) = (found["message"].as_str(), file["filePath"].as_str());
            let (message, path) = (message.unwrap_or_default(), path.unwrap_or_default());
            findings.push(job.finding(rule, severity, message, path, at("line"), at("column")));
        }
    }
    Ok(findings)
}

fn clippy(job: &Job) -> Result<Vec<Finding>> {
    let cargo = tools::find("cargo").context("cargo is not installed")?;
    let mut findings = vec![];
    // Clippy does not say which group a lint is from, so this asks for one kind at a time.
    for (category, groups) in [
        (Category::Performance, &["perf"][..]),
        (Category::Bug, &["correctness", "suspicious", "await_holding_lock"][..]),
    ] {
        let mut command = Command::new(&cargo);
        command.current_dir(&job.project.root).args([
            "clippy",
            "--workspace",
            "--message-format=json",
            "--quiet",
            "--",
        ]);
        command.args(["-A", "clippy::all"]);
        command.args(groups.iter().flat_map(|group| ["--warn".into(), format!("clippy::{group}")]));
        let output = finish(&mut command, 1800, &[0])?;
        for line in output.stdout.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
            let message = &line["message"];
            let spans = message["spans"].as_array().into_iter().flatten();
            let (Some(rule), Some(text), Some(span)) = (
                message["code"]["code"].as_str(),
                message["message"].as_str(),
                spans.into_iter().find(|span| span["is_primary"] == true),
            ) else {
                continue;
            };
            // The compiler's own warnings are mostly about unused code.
            if !rule.starts_with("clippy::") {
                continue;
            }
            let at = |key: &str| span[key].as_u64().unwrap_or(0) as usize;
            let file = span["file_name"].as_str().unwrap_or_default().replace('\\', "/");
            let mut finding = job.finding(rule, Severity::Medium, text, &file, at("line_start"), at("column_start"));
            finding.category = if rule == "clippy::await_holding_lock" { Category::Race } else { category };
            finding.source = "clippy".into();
            findings.push(finding);
        }
    }
    Ok(findings)
}

fn solution(project: &Project) -> Option<PathBuf> {
    let files = std::fs::read_dir(&project.root).ok()?.flatten().map(|entry| entry.path());
    let mut files: Vec<_> =
        files.filter(|path| path.extension().is_some_and(|end| end == "sln" || end == "csproj")).collect();
    files.sort_by_key(|path| path.extension().is_some_and(|end| end == "csproj"));
    files.into_iter().next()
}

fn no_solution(project: &Project) -> Option<&'static str> {
    solution(project).is_none().then_some("there is no .sln or .csproj at the top")
}

fn dotnet(job: &Job) -> Result<Vec<Finding>> {
    // The compiler's other warnings are about style and null checks.
    let useful = Regex::new(r"^(CS4014|CS1717|CS1718|CS0665|CS0251|CS0252|CS0253|CS0420|CA18\d\d|CA2[0-3]\d\d)$")?;
    let mut command = job.command(&job.project.root);
    command.args(["build", "--nologo", "--no-incremental", "-v", "q", "-clp:NoSummary"]);
    command.arg(solution(job.project).context("the solution is gone")?);
    let output = finish(&mut command, 1800, &[0])?;
    let mut findings = vec![];
    for found in job.lines(&output.stdout, r"^\s*(.+?)\((\d+),(\d+)\): warning (\w+): (.+?)(?: \[[^\]]+\])?$") {
        if useful.is_match(&found[4]) {
            let mut finding =
                job.finding(&found[4], Severity::Medium, &found[5], &found[1], number(&found, 2), number(&found, 3));
            if found[4].starts_with("CA18") {
                finding.category = Category::Performance;
            }
            findings.push(finding);
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn files_that_do_not_compile_are_named() {
        let project = Project { root: "/game".into(), engine: Engine::Custom, engine_version: None };
        let (program, langs) = ("clang-tidy".into(), HashSet::new());
        let job = Job { project: &project, program, files: vec![], langs, left_out: Mutex::default() };
        let said = "/game/a.h:3:1: error: unknown type name 'x' [clang-diagnostic-error]\n\
                    /game/b.cpp:9:2: warning: null [clang-analyzer-core.NullDereference]\n\
                    Found compiler error(s).\nError while processing /game/src/a.cpp.\n";
        assert_eq!(not_compiled(&job, said), ["a.h", "src/a.cpp"]);
        job.leave_out(vec!["a.h".into()], "why");
        assert_eq!(job.left_out.into_inner().unwrap()[0].files, ["a.h"]);
    }

    #[test]
    fn clang_tidy_gets_a_build_list_it_can_read() {
        let (game, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(game.path().join("a.cpp"), "").unwrap();
        let root = tools::plain(game.path().canonicalize().unwrap());
        let list = json!([{ "directory": root, "file": "a.cpp", "command": "c++ -Iinc -fplugin=evil.so -c a.cpp" }]);
        std::fs::write(root.join("compile_commands.json"), list.to_string()).unwrap();
        let project = Project { root: root.clone(), engine: Engine::Custom, engine_version: None };
        assert_eq!(safe_build_list(&project, folder.path()).unwrap(), HashSet::from(["a.cpp".to_owned()]));
        let written = std::fs::read(folder.path().join("compile_commands.json")).unwrap();
        let written: Value = serde_json::from_slice(&written).unwrap();
        let wanted = json!([{ "directory": root, "file": "a.cpp", "arguments": ["c++", "-Iinc", "-c", "a.cpp"] }]);
        assert_eq!(written, wanted);
    }

    #[test]
    fn only_options_that_read_code_reach_clang_tidy() {
        let kept = |command: &str| {
            let entry = harmless(&json!({ "directory": "/b", "file": "a.cpp", "command": command }))?;
            let words = entry["arguments"].as_array().unwrap().iter().map(|word| word.as_str().unwrap().to_owned());
            Some(words.collect::<Vec<_>>().join(" "))
        };
        let gcc = "/usr/bin/c++ -I../src -isystem lib -DNAME=1 -std=c++20 -O2 -Wall -o a.o -c a.cpp";
        assert_eq!(kept(gcc).unwrap(), "c++ -I../src -isystem lib -DNAME=1 -std=c++20 -c a.cpp");
        for bad in [
            "clang++ -fplugin=evil.so -c a.cpp",
            "clang++ \"-fpl\"ugin=evil.so -c a.cpp",
            "clang++ -Xclang -load -Xclang evil.so -c a.cpp",
            "clang++ -mllvm -load=evil.so -fpass-plugin=evil.so -c a.cpp",
        ] {
            assert_eq!(kept(bad).unwrap(), "clang++ -c a.cpp", "{bad}");
        }
        for hidden in ["clang++ @options.rsp -c a.cpp", "clang++ -I @options.rsp -c a.cpp", "clang++ -include @a a.cpp"]
        {
            assert_eq!(kept(hidden), None, "{hidden}");
        }
        assert_eq!(kept("cl.exe /Iinc -DX /std:c++20 /O2 /c a.cpp").unwrap(), "cl.exe /Iinc -DX /std:c++20 -c a.cpp");
        assert_eq!(kept("clang++ /Users/me/a.cpp").unwrap(), "clang++ -c a.cpp");
    }
}
