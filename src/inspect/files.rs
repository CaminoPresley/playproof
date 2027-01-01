//! The list of files in a compiled game, and short reads from them. Nothing here starts a program.
use anyhow::{Context as _, Result, bail, ensure};
use regex::bytes::Regex;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Deep enough for a game inside a macOS app inside a folder.
const DEEPEST: usize = 11;
const MOST: usize = 300_000;
/// Files that are a whole game by themselves, whatever lies next to them.
const PACKAGES: [&str; 5] = ["pck", "love", "asar", "nw", "win"];

pub struct Files {
    pub root: PathBuf,
    /// Paths from `root` with forward slashes, the least deep first.
    pub all: Vec<String>,
    /// The program the user pointed at, when it was not a folder.
    pub chosen: Option<String>,
}

impl Files {
    pub fn open(target: &Path) -> Result<Self> {
        let target = target.canonicalize().with_context(|| format!("cannot open {}", target.display()))?;
        let target = crate::tools::plain(target);
        if target.is_dir() {
            return Ok(Self { all: walk(&target)?, root: target, chosen: None });
        }
        let root = target.parent().context("the file has no folder")?.to_path_buf();
        let name = target.file_name().context("the file has no name")?.to_string_lossy().into_owned();
        let (stem, ending) = split(&name);
        if ["apk", "aab", "ipa", "zip", "7z", "rar", "dmg"].contains(&ending.as_str()) {
            bail!("{name} is a package: unpack it, then inspect the folder");
        }
        if PACKAGES.contains(&ending.as_str()) {
            return Ok(Self { root, all: vec![name.clone()], chosen: Some(name) });
        }
        let mut all = walk(&root)?;
        // Another game in the same folder must not be taken for this one.
        all.retain(|path| {
            let (top, inside) = path.split_once('/').map_or((path.as_str(), false), |(top, _)| (top, true));
            let (other, ending) = split(top);
            let owner = if inside { top.strip_suffix("_Data") } else { None };
            let program = !inside && ["exe", "pck", "x86_64"].contains(&ending.as_str());
            owner.is_none_or(|owner| owner == stem) && (!program || other == stem)
        });
        Ok(Self { root, all, chosen: Some(name) })
    }

    pub fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    /// The least deep file with one of these names, in any case.
    pub fn named(&self, names: &[&str]) -> Option<&str> {
        self.all.iter().map(String::as_str).find(|path| names.iter().any(|name| base(path).eq_ignore_ascii_case(name)))
    }

    pub fn ending<'a>(&'a self, ending: &'a str) -> impl Iterator<Item = &'a str> {
        self.all.iter().map(String::as_str).filter(move |path| split(base(path)).1 == ending)
    }

    /// Files directly in `folder`, which is empty for the top.
    pub fn within<'a>(&'a self, folder: &'a str) -> impl Iterator<Item = &'a str> {
        self.all.iter().map(String::as_str).filter(move |path| parent(path) == folder)
    }

    /// A file that only a project in source form has.
    pub fn source_project(&self) -> Option<&str> {
        const MARKS: [&str; 3] = ["project.godot", "Cargo.toml", "ProjectSettings/ProjectVersion.txt"];
        let mark = |path: &&str| {
            MARKS.contains(path) || !path.contains('/') && ["uproject", "yyp", "sln"].contains(&split(path).1.as_str())
        };
        self.all.iter().map(String::as_str).find(mark)
    }

    /// Programs for Windows, Linux and macOS, the chosen one first.
    pub fn programs(&self) -> Vec<&str> {
        let maybe = |path: &&str| {
            let ending = split(base(path)).1;
            ending == "exe"
                || ["", "x86_64", "x86", "arm64"].contains(&ending.as_str())
                    && read_part(&self.path(path), 0, 4).is_some_and(|start| is_program(&start))
        };
        let mut found: Vec<_> = self.all.iter().map(String::as_str).filter(maybe).collect();
        found.sort_by_key(|path| Some(*path) != self.chosen.as_deref());
        found
    }
}

fn is_program(start: &[u8]) -> bool {
    let mac = [[0xcf, 0xfa, 0xed, 0xfe], [0xce, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe]];
    start.starts_with(b"\x7fELF") || start.starts_with(b"MZ") || mac.iter().any(|magic| start == magic)
}

pub fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// A file name without its ending, and the ending in small letters.
pub fn split(name: &str) -> (String, String) {
    match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem.into(), ending.to_ascii_lowercase()),
        _ => (name.into(), String::new()),
    }
}

fn walk(root: &Path) -> Result<Vec<String>> {
    let mut all = vec![];
    let walker = ignore::WalkBuilder::new(root).standard_filters(false).max_depth(Some(DEEPEST)).build();
    for entry in walker.filter_map(|entry| entry.ok()) {
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && let Ok(path) = entry.path().strip_prefix(root)
        {
            all.push(path.to_string_lossy().replace('\\', "/"));
        }
        ensure!(all.len() <= MOST, "{} holds more than {MOST} files. Point at the game's own folder", root.display());
    }
    all.sort_by(|a, b| (a.matches('/').count(), a).cmp(&(b.matches('/').count(), b)));
    Ok(all)
}

/// Up to `size` bytes from `start`. None when the file cannot be read.
pub fn read_part(path: &Path, start: u64, size: usize) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![];
    file.take(size as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

pub fn size(path: &Path) -> u64 {
    path.metadata().map_or(0, |about| about.len())
}

/// Looks through a file of any size for the first match, and returns its groups that matched.
pub fn search(path: &Path, pattern: &str) -> Option<Vec<Vec<u8>>> {
    const OVERLAP: usize = 4096;
    let pattern = Regex::new(pattern).expect("a fixed pattern");
    let mut file = File::open(path).ok()?;
    let mut window = vec![];
    loop {
        let before = window.len();
        (&mut file).take(8 << 20).read_to_end(&mut window).ok()?;
        let last = window.len() == before;
        if let Some(found) = pattern.captures(&window) {
            return Some(found.iter().flatten().map(|group| group.as_bytes().to_vec()).collect());
        }
        if last {
            return None;
        }
        // A match may lie across two reads.
        window.drain(..window.len().saturating_sub(OVERLAP));
    }
}

pub fn contains(path: &Path, text: &str) -> bool {
    search(path, &regex::escape(text)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_a_match_across_two_reads() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = vec![b'.'; (8 << 20) - 3];
        bytes.extend(b"needle-42 and more");
        std::fs::write(file.path(), &bytes).unwrap();
        assert_eq!(search(file.path(), r"needle-(\d+)").unwrap()[1], b"42");
        assert!(!contains(file.path(), "thread"));
    }
}
