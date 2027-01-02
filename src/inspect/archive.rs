//! Takes the source files out of web and LÖVE games, which ship them in an ordinary archive.
use super::files::{base, read_part, size, split};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use serde_json::Value;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Endings worth scanning. Pictures and sounds stay where they are.
const SOURCE: [&str; 14] =
    ["js", "mjs", "cjs", "jsx", "ts", "tsx", "json", "html", "lua", "moon", "glsl", "frag", "vert", "wgsl"];
const LARGEST_FILE: u64 = 32 << 20;
/// A small archive can claim to hold terabytes.
const LARGEST_TOTAL: u64 = 1 << 30;

/// Writes files below one folder, and keeps count.
struct Writer<'a> {
    folder: &'a Path,
    files: usize,
    bytes: u64,
    /// Files that are not whole: too big, or cut off.
    left_out: Vec<String>,
}

impl Writer<'_> {
    fn add(&mut self, name: &str, mut content: impl Read) -> Result<()> {
        let Some(path) = safe(name) else { return Ok(()) };
        let path = self.folder.join(path);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        let mut file = File::create(&path).with_context(|| format!("cannot write {}", path.display()))?;
        let bytes = std::io::copy(&mut content.by_ref().take(LARGEST_FILE + 1), &mut file)?;
        if bytes > LARGEST_FILE {
            drop(file);
            std::fs::remove_file(&path)?;
            self.left_out.push(name.trim_start_matches('/').into());
            return Ok(());
        }
        self.bytes += bytes;
        ensure!(self.bytes <= LARGEST_TOTAL, "stopped: it unpacks to more than {LARGEST_TOTAL} bytes of source");
        self.files += 1;
        Ok(())
    }
}

/// Whether a file holds code of the game itself.
fn wanted(name: &str) -> bool {
    SOURCE.contains(&split(base(name)).1.as_str()) && !name.split(['/', '\\']).any(|part| part == "node_modules")
}

/// A name from an archive as a path that cannot leave the folder it goes into.
fn safe(name: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = name.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".").collect();
    let bad = |part: &&str| *part == ".." || part.contains([':', '\0']);
    (!parts.is_empty() && !parts.iter().any(bad)).then(|| parts.iter().collect())
}

type Zip = zip::ZipArchive<BufReader<File>>;

fn open_zip(path: &Path) -> Result<Zip> {
    // Also finds an archive that lies behind a program.
    zip::ZipArchive::new(BufReader::new(File::open(path)?)).with_context(|| format!("cannot read {}", path.display()))
}

pub fn zip_has(path: &Path, name: &str) -> bool {
    open_zip(path).is_ok_and(|mut zip| zip.by_name(name).is_ok())
}

/// Takes the source files out of a zip. Returns the names of those that are not whole.
pub fn unzip(path: &Path, folder: &Path) -> Result<Vec<String>> {
    let mut zip = open_zip(path)?;
    let mut writer = Writer { folder, files: 0, bytes: 0, left_out: vec![] };
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        let name = entry.name()?.into_owned();
        let keep = entry.is_file() && wanted(&name);
        ensure!(!(keep && entry.encrypted()), "{name} is encrypted");
        drop(entry);
        if keep {
            writer.add(&name, zip.by_index(index).with_context(|| format!("cannot unpack {name}"))?)?;
        }
    }
    Ok(writer.left_out)
}

/// Takes the source files out of an Electron `app.asar`. Returns the names of those that are not whole.
pub fn unasar(path: &Path, folder: &Path) -> Result<Vec<String>> {
    let start = read_part(path, 0, 16).filter(|start| start.len() == 16).context("the file is too short")?;
    let number = |at: usize| u64::from(u32::from_le_bytes([start[at], start[at + 1], start[at + 2], start[at + 3]]));
    let (data, length) = (8 + number(4), number(12));
    let total = size(path);
    ensure!(number(0) == 4 && length <= total, "{} is not an asar archive", path.display());
    let list = read_part(path, 16, length as usize).context("cannot read its list of files")?;
    let list: Value = serde_json::from_slice(&list).context("its list of files is not valid")?;
    let mut archive = File::open(path)?;
    let mut writer = Writer { folder, files: 0, bytes: 0, left_out: vec![] };
    // Files that are too big for the archive, or must be real files, lie next to it.
    let mut name = path.file_name().context("the archive has no name")?.to_owned();
    name.push(".unpacked");
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // A link, the folder itself or one in it, could lead to files that are not the game's.
    let beside = tools::inside(parent, Path::new(&name));
    let mut waiting = vec![(String::new(), &list)];
    while let Some((name, entry)) = waiting.pop() {
        if let Some(files) = entry["files"].as_object() {
            waiting.extend(files.iter().map(|(file, entry)| (format!("{name}/{file}"), entry)));
            continue;
        }
        if !wanted(&name) {
            continue;
        }
        if entry["unpacked"] == true {
            let file = safe(&name).and_then(|name| tools::inside(beside.as_deref()?, &name));
            match file.and_then(|file| File::open(file).ok()) {
                Some(file) => writer.add(&name, file)?,
                None => writer.left_out.push(name.trim_start_matches('/').into()),
            }
        } else if let (Some(offset), Some(size)) =
            (entry["offset"].as_str().and_then(|it| it.parse::<u64>().ok()), entry["size"].as_u64())
        {
            let start = data.saturating_add(offset);
            // A damaged entry. Some systems refuse to seek that far, and the other files are still good.
            if start.saturating_add(size) > total {
                writer.left_out.push(name.trim_start_matches('/').into());
            } else {
                archive.seek(SeekFrom::Start(start))?;
                writer.add(&name, (&mut archive).take(size))?;
            }
        }
    }
    Ok(writer.left_out)
}

/// Copies the source files of a game that is not packed. Returns the names of those that are not whole.
pub fn copy(from: &Path, folder: &Path) -> Result<Vec<String>> {
    let mut writer = Writer { folder, files: 0, bytes: 0, left_out: vec![] };
    let walker = ignore::WalkBuilder::new(from)
        .standard_filters(false)
        .filter_entry(|entry| entry.file_name() != "node_modules")
        .build();
    for entry in walker.filter_map(|entry| entry.ok()).filter(|it| it.file_type().is_some_and(|kind| kind.is_file())) {
        let name = entry.path().strip_prefix(from)?.to_string_lossy().into_owned();
        if wanted(&name) {
            writer.add(&name, File::open(entry.path())?)?;
        }
    }
    Ok(writer.left_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_folder() {
        for bad in ["../a.js", "a/../../b.js", "..\\a.js", "C:\\a.js", "", "/", "a\0b"] {
            assert_eq!(safe(bad), None, "{bad}");
        }
        assert_eq!(safe("/a/./b.js"), Some(["a", "b.js"].iter().collect()));
    }
}
