//! What kind of game a folder holds, and which files are its own code.
use crate::config::Config;
use crate::scan::language::Lang;
use crate::tools;
use anyhow::{Context as _, Result, bail};
use ignore::WalkBuilder;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    Unity,
    Unreal,
    Godot,
    Bevy,
    #[serde(alias = "gamemaker")]
    GameMaker,
    Roblox,
    #[serde(alias = "monogame")]
    MonoGame,
    #[serde(alias = "löve", alias = "love2d")]
    Love,
    Web,
    /// Anything else with code we can read.
    Custom,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Unity => "Unity",
            Self::Unreal => "Unreal Engine",
            Self::Godot => "Godot",
            Self::Bevy => "Bevy",
            Self::GameMaker => "GameMaker",
            Self::Roblox => "Roblox",
            Self::MonoGame => "MonoGame",
            Self::Love => "LÖVE",
            Self::Web => "Web",
            Self::Custom => "no known engine",
        }
    }

    /// Reads the name used in `playproof.toml`.
    pub fn parse(name: &str) -> Result<Self> {
        serde_json::from_value(name.to_lowercase().into()).with_context(|| {
            format!(
                "unknown engine {name}: use unity, unreal, godot, bevy, game-maker, roblox, mono-game, love, web or custom"
            )
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub root: PathBuf,
    pub engine: Engine,
    /// The engine's version, when the project files say it.
    #[serde(default)]
    pub engine_version: Option<String>,
}

/// The game's own source files. Paths are from the project folder, with forward slashes.
#[derive(Debug, Default)]
pub struct Files {
    pub code: Vec<(String, Lang)>,
    /// GameMaker Language, which has no parser of its own.
    pub gml: Vec<String>,
    /// Folders left out because they hold other people's code or build output.
    pub libraries: Vec<String>,
    /// How many test, editor and generated files were left out.
    pub tests: usize,
    pub generated: usize,
    /// Files over the size limit, which are left out too.
    pub big: Vec<String>,
}

/// A bigger file is data or generated code.
const MAX_FILE: u64 = 1024 * 1024;

const LIBRARIES: &[&str] = &[
    "node_modules",
    "bower_components",
    "libs",
    "deps",
    "vendor",
    "vendors",
    "thirdparty",
    "third_party",
    "third-party",
    "3rdparty",
    "external",
    "externals",
    "extern",
    "addons",
    "intermediate",
    "binaries",
    "deriveddatacache",
    "packagecache",
    "__pycache__",
];

impl Project {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
        let root = tools::plain(root);
        if !root.is_dir() {
            bail!("{} is not a folder", root.display());
        }
        let (engine, engine_version) = detect(&root);
        let (engine, engine_version) = match Config::load(&root)?.project.engine {
            Some(name) if Engine::parse(&name)? != engine => (Engine::parse(&name)?, None),
            _ => (engine, engine_version),
        };
        Ok(Self { root, engine, engine_version })
    }

    /// Lists the game's own code: no libraries, no tests, nothing that .gitignore or `exclude` leaves out.
    pub fn files(&self, exclude: &[String]) -> Result<Files> {
        let mut globs = globset::GlobSetBuilder::new();
        for glob in exclude {
            globs.add(globset::Glob::new(glob).with_context(|| format!("{glob} is not a valid glob"))?);
        }
        let globs = globs.build()?;
        let libraries = Arc::new(Mutex::new(BTreeSet::new()));
        let mut files = Files::default();
        for entry in walk(&self.root, Some(self.engine), None, Some(libraries.clone())) {
            let path = entry.path();
            let name = self.relative(path);
            if globs.is_match(&name) {
                continue;
            }
            let lang = Lang::of(path);
            let gml = path.extension().is_some_and(|extension| extension == "gml");
            if lang.is_none() && !gml {
                continue;
            }
            if is_test(&name, self.engine) {
                files.tests += 1;
            } else if is_generated(&name) {
                files.generated += 1;
            } else if entry.metadata().is_ok_and(|data| data.len() > MAX_FILE) {
                files.big.push(name);
            } else if let Some(lang) = lang {
                files.code.push((name, lang));
            } else {
                files.gml.push(name);
            }
        }
        files.code.sort();
        files.gml.sort();
        files.libraries = libraries.lock().unwrap().iter().map(|path: &PathBuf| self.relative(path)).collect();
        Ok(files)
    }

    /// A path from the project folder, with forward slashes.
    pub fn relative(&self, path: &Path) -> String {
        tools::slashes(path.strip_prefix(&self.root).unwrap_or(path))
    }

    /// Where one of its files is. None when it is missing, or a link leads out of the project.
    pub fn inside(&self, file: &str) -> Option<PathBuf> {
        tools::inside(&self.root, Path::new(file))
    }
}

/// Every file that is not hidden, ignored by git, or inside a library folder. Links are not followed.
fn walk(
    root: &Path,
    engine: Option<Engine>,
    depth: Option<usize>,
    libraries: Option<Arc<Mutex<BTreeSet<PathBuf>>>>,
) -> impl Iterator<Item = ignore::DirEntry> {
    WalkBuilder::new(root)
        .require_git(false)
        .git_global(false)
        .max_depth(depth)
        // Every system lists a folder in its own order, and the result must not depend on that.
        .sort_by_file_name(Ord::cmp)
        .filter_entry(move |entry| {
            let folder = entry.depth() > 0 && entry.file_type().is_some_and(|kind| kind.is_dir());
            let library = folder && is_library(entry.path(), engine);
            if library && let Some(libraries) = &libraries {
                libraries.lock().unwrap().insert(entry.path().to_owned());
            }
            !library
        })
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
}

fn is_library(folder: &Path, engine: Option<Engine>) -> bool {
    let name = folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let beside = |file: &str| folder.parent().is_some_and(|parent| parent.join(file).exists());
    let more: &[&str] = match engine {
        Some(Engine::Unity) => &["temp", "logs", "obj", "plugins", "textmesh pro"],
        Some(Engine::Unreal) => &["saved", "build"],
        Some(Engine::Roblox) => &["packages", "serverpackages", "devpackages", "_index"],
        Some(Engine::MonoGame) => &["bin", "obj"],
        Some(Engine::Love) => &["lib", "libraries"],
        Some(Engine::Web) => &["dist", "build", "out"],
        Some(Engine::Godot) => &["bin", "obj"],
        Some(Engine::Custom) => &["build", "bin", "obj", "dist", "_deps"],
        _ => &[],
    };
    LIBRARIES.contains(&name.as_str())
        || (engine == Some(Engine::Unity) && name.starts_with("com.unity."))
        || more.contains(&name.as_str())
        || name.starts_with("cmake-build")
        || (name == "library" && beside("Assets"))
        || (name == "target" && (beside("Cargo.toml") || folder.join("CACHEDIR.TAG").exists()))
}

pub(crate) fn is_test(path: &str, engine: Engine) -> bool {
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or_default().to_lowercase();
    let stem = file.split('.').next().unwrap_or_default();
    parts.any(|folder| match folder.to_lowercase().as_str() {
        "test" | "tests" | "__tests__" | "spec" | "specs" | "benches" | "playmode" | "editmode" => true,
        "editor" => engine == Engine::Unity,
        _ => false,
    }) || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || [".test.", ".spec."].iter().any(|part| file.contains(part))
}

fn is_generated(path: &str) -> bool {
    let path = path.to_lowercase();
    [".min.js", ".g.cs", ".designer.cs", ".gen.cpp", ".bundle.js", ".d.ts"].iter().any(|end| path.ends_with(end))
        || path.contains(".generated.")
}

/// Looks for the files each engine needs. The one nearest to the top of the project wins.
fn detect(root: &Path) -> (Engine, Option<String>) {
    let mut best: Option<(usize, Engine, Option<String>)> = None;
    let (mut page, mut scripts, mut others) = (false, 0, 0);
    for entry in walk(root, None, Some(5), None) {
        page |= matches!(extension(entry.path()).as_str(), "html" | "htm") || entry.file_name() == "package.json";
        match Lang::of(entry.path()) {
            Some(Lang::JavaScript | Lang::TypeScript | Lang::Tsx) => scripts += 1,
            Some(_) => others += 1,
            None => {}
        }
        let Some((engine, version)) = marker(entry.path()) else { continue };
        let better = match &best {
            None => true,
            // Two files of one engine side by side: take the one that names the version.
            Some((depth, known, None)) if *depth == entry.depth() && *known == engine => version.is_some(),
            Some((depth, ..)) => entry.depth() < *depth,
        };
        if better {
            best = Some((entry.depth(), engine, version));
        }
    }
    match best {
        Some((_, engine, version)) => (engine, version),
        None if page && scripts > others => (Engine::Web, None),
        None => (Engine::Custom, None),
    }
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Says which engine a file belongs to, and the version it names.
fn marker(path: &Path) -> Option<(Engine, Option<String>)> {
    let name = path.file_name()?.to_str()?;
    let read = || {
        let small = path.metadata().is_ok_and(|data| data.len() < MAX_FILE);
        if small { std::fs::read_to_string(path).unwrap_or_default() } else { String::new() }
    };
    let find = |text: &str, pattern: &str| {
        Some(Regex::new(pattern).expect("a fixed pattern").captures(text)?.get(1)?.as_str().to_string())
    };
    match (name, extension(path).as_str()) {
        ("ProjectVersion.txt", _) => Some((Engine::Unity, find(&read(), r"m_EditorVersion:\s*(\S+)"))),
        ("manifest.json", _) if path.parent()?.ends_with("Packages") && read().contains("com.unity.") => {
            Some((Engine::Unity, None))
        }
        (_, "uproject") => Some((Engine::Unreal, find(&read(), r#""EngineAssociation"\s*:\s*"([\d.]+)""#))),
        ("project.godot", _) => {
            let text = read();
            let version = find(&text, r#"config/features=\w+\(\s*"(\d[\d.]*)""#)
                .or_else(|| text.contains("config_version=4").then(|| "3".into()));
            Some((Engine::Godot, version))
        }
        ("Cargo.toml", _) => {
            let toml: toml::Table = toml::from_str(&read()).ok()?;
            let places = [Some(&toml), toml.get("workspace").and_then(|part| part.as_table())];
            let bevy: Vec<_> =
                places.into_iter().flatten().filter_map(|part| part.get("dependencies")?.get("bevy")).collect();
            let version =
                bevy.iter().find_map(|bevy| bevy.as_str().or_else(|| bevy.get("version").and_then(|v| v.as_str())));
            (!bevy.is_empty())
                .then(|| (Engine::Bevy, version.map(|text| text.trim_start_matches(['=', '^', '~', ' ']).to_string())))
        }
        (_, "yyp") => Some((Engine::GameMaker, find(&read(), r#""IDEVersion"\s*:\s*"([\d.]+)""#))),
        (_, "rbxl" | "rbxlx") => Some((Engine::Roblox, None)),
        (_, "json") if name.ends_with(".project.json") && read().contains("\"tree\"") => Some((Engine::Roblox, None)),
        (_, "csproj") => {
            let text = read();
            let framework = ["MonoGame.Framework", "nkast.Xna.Framework", "FNA"];
            framework
                .iter()
                .any(|name| text.contains(name))
                .then(|| (Engine::MonoGame, find(&text, r#"MonoGame\.Framework[^>]*Version="([\d.]+)""#)))
        }
        ("conf.lua", _) if read().contains("love.conf") => {
            Some((Engine::Love, find(&read(), r#"version\s*=\s*["']([\d.]+)["']"#)))
        }
        ("main.lua", _) if read().contains("love.") => Some((Engine::Love, None)),
        ("package.json", _) => {
            let json: serde_json::Value = serde_json::from_str(&read()).ok()?;
            let libraries =
                ["phaser", "three", "pixi.js", "@babylonjs/core", "babylonjs", "playcanvas", "kaboom", "kaplay"];
            libraries.iter().find_map(|name| {
                let version = ["dependencies", "devDependencies"].iter().find_map(|part| json.get(part)?.get(name))?;
                let version = version.as_str().unwrap_or_default().trim_start_matches(['^', '~', '=']);
                Some((Engine::Web, Some(format!("{name} {version}"))))
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(files: &[(&str, &str)]) -> (tempfile::TempDir, Project) {
        let folder = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let project = Project::open(folder.path()).unwrap();
        (folder, project)
    }

    #[test]
    fn knows_every_engine_and_its_version() {
        let cases: &[(&str, &str, Engine, Option<&str>)] = &[
            ("ProjectSettings/ProjectVersion.txt", "m_EditorVersion: 6000.0.3f1\n", Engine::Unity, Some("6000.0.3f1")),
            ("Packages/manifest.json", r#"{"dependencies":{"com.unity.ugui":"2.0.0"}}"#, Engine::Unity, None),
            ("Hero.uproject", r#"{"EngineAssociation": "5.6"}"#, Engine::Unreal, Some("5.6")),
            (
                "project.godot",
                "config_version=5\nconfig/features=PackedStringArray(\"4.4\", \"Mobile\")",
                Engine::Godot,
                Some("4.4"),
            ),
            ("Cargo.toml", "[dependencies]\nbevy = { version = \"=0.18.0\" }", Engine::Bevy, Some("0.18.0")),
            ("Cargo.toml", "[workspace.dependencies]\nbevy = \"0.18\"", Engine::Bevy, Some("0.18")),
            ("Cargo.toml", "[dependencies]\nmacroquad = \"0.4\"", Engine::Custom, None),
            ("Game.yyp", r#"{"MetaData":{"IDEVersion":"2024.8.1.171",},}"#, Engine::GameMaker, Some("2024.8.1.171")),
            ("default.project.json", r#"{"name":"g","tree":{"$className":"DataModel"}}"#, Engine::Roblox, None),
            (
                "Game.csproj",
                r#"<PackageReference Include="MonoGame.Framework.DesktopGL" Version="3.8.2" />"#,
                Engine::MonoGame,
                Some("3.8.2"),
            ),
            ("conf.lua", "function love.conf(t) t.version = \"11.5\" end", Engine::Love, Some("11.5")),
            ("main.lua", "function love.draw() end", Engine::Love, None),
            ("package.json", r#"{"dependencies":{"phaser":"^3.80.1"}}"#, Engine::Web, Some("phaser 3.80.1")),
            ("main.cpp", "int main() {}", Engine::Custom, None),
            ("index.html", "<script src=game.js>", Engine::Custom, None),
        ];
        for (file, text, engine, version) in cases {
            let (_folder, project) = game(&[(file, text)]);
            assert_eq!((project.engine, project.engine_version.as_deref()), (*engine, *version), "{file}");
        }
    }

    #[test]
    fn the_engine_can_be_set_by_hand() {
        let (folder, project) =
            game(&[("main.cpp", "int main() {}"), ("playproof.toml", "[project]\nengine = \"gamemaker\"")]);
        assert_eq!(project.engine, Engine::GameMaker);
        std::fs::write(folder.path().join("playproof.toml"), "[project]\nengine = \"quake\"").unwrap();
        assert!(Project::open(folder.path()).is_err());
    }

    #[test]
    fn lists_only_the_games_own_code() {
        let (_folder, project) = game(&[
            ("ProjectSettings/ProjectVersion.txt", "m_EditorVersion: 1"),
            (".gitignore", "/Ignored/\n"),
            ("Assets/Player.cs", ""),
            ("Assets/Old.cs", ""),
            ("Assets/Editor/Tool.cs", ""),
            ("Assets/Plugins/Tween/Tween.cs", ""),
            ("Assets/Input.generated.cs", ""),
            ("Library/PackageCache/x/A.cs", ""),
            ("Ignored/B.cs", ""),
        ]);
        let files = project.files(&["**/Old.cs".into()]).unwrap();
        assert_eq!(files.code, [("Assets/Player.cs".to_string(), Lang::CSharp)]);
        assert_eq!(files.libraries, ["Assets/Plugins", "Library"]);
        assert_eq!((files.tests, files.generated), (1, 1));
    }

    #[test]
    fn a_game_inside_an_ignored_folder_is_still_read() {
        let (folder, _) = game(&[(".gitignore", ".playproof/\n"), (".playproof/try/main.cpp", "int main() {}")]);
        let project = Project::open(&folder.path().join(".playproof/try")).unwrap();
        assert_eq!(project.files(&[]).unwrap().code.len(), 1);
    }
}
