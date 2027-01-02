//! Files an attempt may not change, because they decide how it is judged.
use crate::config::Config;
use crate::tools;
use anyhow::{Context as _, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Whatever the case of the letters.
const TESTS: &[&str] = &[
    "**/{test,tests,__tests__,spec,specs}/**",
    "**/{test,tests}.*",
    "**/test_*.*",
    "**/*_{test,tests,spec}.*",
    "**/*.{test,tests,spec}.*",
    "**/*.{test,tests,spec,specs}/**",
    "**/{conftest.py,pytest.ini,tox.ini,.gutconfig.json,.busted,.runsettings,*.runsettings,nextest.toml}",
    "**/{jest,vitest,playwright,karma,cypress}.config.*",
    "**/.mocharc.*",
    "**/addons/{gut,gdunit4}/**",
];
/// `PlayerTests.cs`, but not `contest.cs`.
const TESTS_BY_CASE: &[&str] = &["**/*[a-z0-9_]{Test,Tests,Spec}.*", "**/*[a-z0-9]{Test,Tests}/**"];
const SETTINGS: &[&str] = &[
    "**/playproof.toml",
    "**/{sgconfig.yml,sgconfig.yaml,.ast-grep/**}",
    "**/{.clang-tidy,.clang-tidy-ignore,.clangd,.editorconfig,.globalconfig,*.ruleset,directory.build.*}",
    "**/{clippy.toml,.clippy.toml,ruff.toml,.ruff.toml,.flake8,.pylintrc,mypy.ini,pyrightconfig.json}",
    "**/{.eslintrc*,.eslintignore,eslint.config.*,biome.json*,.oxlintrc.json,.semgrepignore,.semgrep.yml,.semgrep/**}",
    "**/{selene.toml,.luacheckrc,.luaurc,gdlintrc,.gdlintrc,.cppcheck*,*suppressions.xml,*suppressions.txt}",
    "**/{.gitignore,.gitattributes,.gitmodules,.ignore,.rgignore}",
];

pub struct Rules {
    tests: GlobSet,
    settings: GlobSet,
    /// What the build and test commands read, anywhere in the repository: a workspace is set up above the game.
    runners: GlobSet,
    /// From `[improve] protect`, matched from the game's folder.
    extra: GlobSet,
}

impl Rules {
    pub fn new(config: &Config) -> Result<Self> {
        let set = |lists: &[(&[String], bool)]| -> Result<GlobSet> {
            let mut set = GlobSetBuilder::new();
            for (list, any_case) in lists {
                for glob in *list {
                    let built = GlobBuilder::new(glob).case_insensitive(*any_case).build();
                    set.add(built.with_context(|| format!("`{glob}` is not a valid pattern"))?);
                }
            }
            Ok(set.build()?)
        };
        let own = |list: &[&str]| list.iter().map(|glob| glob.to_string()).collect::<Vec<_>>();
        let mut extra = config.improve.protect.clone();
        // A folder name protects everything in it.
        extra.extend(config.improve.protect.iter().map(|glob| format!("{}/**", glob.trim_end_matches('/'))));
        extra.extend(config.bench.inputs.clone().map(|path| globset::escape(&tools::slashes(Path::new(&path)))));
        extra.extend(scripts(config).iter().map(|path| globset::escape(path)));
        Ok(Self {
            tests: set(&[(&own(TESTS), true), (&own(TESTS_BY_CASE), false)])?,
            settings: set(&[(&own(SETTINGS), true)])?,
            runners: set(&[(&own(&runner_files(config)), true)])?,
            extra: set(&[(&extra, false)])?,
        })
    }

    /// Why this file may not change, if it may not. `path` starts at the top of the repository, `game` is the
    /// game's folder in it.
    pub fn forbid(&self, path: &str, game: &str) -> Option<&'static str> {
        let inside = path.strip_prefix(game).map(|rest| rest.trim_start_matches('/'));
        if self.tests.is_match(path) {
            Some("tests")
        } else if self.settings.is_match(path) {
            Some("settings of playproof, a scanner or git")
        } else if self.runners.is_match(path) {
            Some("files that say what the build and test commands do")
        } else {
            inside.is_some_and(|path| self.extra.is_match(path)).then_some("files protected by playproof.toml")
        }
    }
}

/// Files that say what `npm test` or `make test` really does.
fn runner_files(config: &Config) -> Vec<&'static str> {
    let lines = [&config.commands.build, &config.commands.test].into_iter().flatten();
    let words: Vec<&str> = lines.flat_map(|line| line.split([' ', '"', '\'', '&', ';', '|', '/', '\\'])).collect();
    let plain = |word: &str| {
        let word = word.to_lowercase();
        let ends = [".exe", ".cmd", ".bat", ".ps1"]; // as `npm.cmd` on Windows
        ends.iter().find_map(|end| word.strip_suffix(end)).unwrap_or(&word).to_owned()
    };
    let words: Vec<String> = words.into_iter().map(plain).collect();
    let runs = |names: &[&str]| words.iter().any(|word| names.contains(&word.as_str()));
    let mut files = vec![];
    if runs(&["npm", "npx", "pnpm", "yarn", "bun", "node"]) {
        files.extend(["**/package.json", "**/.npmrc"]);
    }
    if runs(&["make", "gmake", "mingw32-make"]) {
        files.extend(["**/{Makefile,makefile,GNUmakefile}", "**/*.mk"]);
    }
    if runs(&["just"]) {
        files.push("**/{justfile,Justfile,.justfile}");
    }
    if runs(&["cargo"]) {
        files.extend(["**/Cargo.toml", "**/.cargo/**"]);
    }
    if runs(&["gradle", "gradlew", "mvn", "mvnw"]) {
        files.extend(["**/*.gradle", "**/*.gradle.kts", "**/pom.xml"]);
    }
    files
}

/// Scripts that the build and test commands start. Changing one would change what "it passes" means.
/// Game code that a command names, such as `python game.py`, stays free to change.
fn scripts(config: &Config) -> Vec<String> {
    let lines = [&config.commands.build, &config.commands.test].into_iter().flatten();
    let words = lines.flat_map(|line| line.split([' ', '"', '\'', '&', ';', '|'])).map(|word| word.replace('\\', "/"));
    let is_script = |word: &String| {
        let path = Path::new(word);
        let end = path.extension().map(|end| end.to_string_lossy().to_lowercase()).unwrap_or_default();
        let stem = path.file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
        let job = ["test", "check", "build", "verify"].iter().any(|job| stem.contains(job));
        matches!(end.as_str(), "sh" | "bat" | "cmd" | "ps1" | "mk") || (!end.is_empty() && job)
    };
    words.filter(is_script).map(|word| word.trim_start_matches("./").to_owned()).collect()
}

/// Changes when any installed extension changes. They live outside the game, but they help to judge it.
pub fn extensions() -> Result<String> {
    let folder = tools::home()?.join("extensions");
    let mut all = fingerprint(&folder)?;
    // The compiled programs, which lie in folders that the fingerprint leaves out.
    for (name, extension) in crate::extensions::all(&folder)? {
        let Some(program) = extension.ok().and_then(|extension| extension.program().ok()) else { continue };
        if program.starts_with(&folder) {
            all += &format!(" {name} {:x}", Sha256::digest(std::fs::read(program)?));
        }
    }
    Ok(all)
}

fn fingerprint(folder: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    if !folder.exists() {
        return Ok(String::new());
    }
    // Things programs write while they run are not changes.
    let made = ["__pycache__", "node_modules", "target", ".git", "bin", "obj"];
    let walk = ignore::WalkBuilder::new(folder)
        .standard_filters(false)
        .sort_by_file_path(Path::cmp)
        .filter_entry(move |entry| !made.contains(&&*entry.file_name().to_string_lossy()))
        .build();
    for entry in walk {
        let entry = entry?;
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && entry.path().extension().is_none_or(|end| end != "log")
        {
            hash.update(entry.path().to_string_lossy().as_bytes());
            hash.update(std::fs::read(entry.path())?);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_tests_and_settings_but_not_game_code() {
        let mut config = Config::default();
        config.commands.test = Some("python tools/run_checks.py && ./ci.sh && python game.py --test".into());
        config.commands.build = Some("NPM.cmd run build && make assets && cargo.exe build".into());
        config.improve.protect = vec!["levels".into()];
        let rules = Rules::new(&config).unwrap();
        for path in [
            "game/tests/a.py",
            "game/Assets/Tests/Jump.cs",
            "game/JumpTests.cs",
            "game/test_jump.py",
            "game/a.spec.ts",
            "game/playproof.toml",
            ".gitignore",
            "game/.clang-tidy",
            "game/tools/run_checks.py",
            "game/ci.sh",
            "game/package.json",
            "game/Makefile",
            "game/Cargo.toml",
            "Cargo.toml",
            ".cargo/config.toml",
            "game/levels/one.json",
            "game/Jump.Tests/Jump.cs",
            "game/src/jump_test.go",
        ] {
            assert!(rules.forbid(path, "game").is_some(), "{path}");
        }
        for path in ["game/game.py", "game/contest.cs", "game/latest.json", "game/src/player.cs", "game/Attest/a.cs"] {
            assert!(rules.forbid(path, "game").is_none(), "{path}");
        }
    }

    #[test]
    fn a_changed_extension_changes_the_fingerprint_but_its_leftovers_do_not() {
        let folder = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("mine/extension.toml", "api = 1");
        write("mine/.hidden.py", "1");
        let before = fingerprint(folder.path()).unwrap();
        write("mine/__pycache__/main.pyc", "made while running");
        assert_eq!(fingerprint(folder.path()).unwrap(), before);
        write("mine/.hidden.py", "2");
        assert_ne!(fingerprint(folder.path()).unwrap(), before);
    }
}
