//! Just enough of each file format to name an engine, its version and its protection.
use super::files::{read_part, search, size};
use std::path::Path;

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn long(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// A Windows program or library.
pub struct Pe {
    /// Holds .NET code.
    pub managed: bool,
    pub sections: Vec<String>,
}

pub fn pe(path: &Path) -> Option<Pe> {
    let bytes = read_part(path, 0, 64 << 10)?;
    let start = bytes.starts_with(b"MZ").then(|| number(&bytes, 0x3c))?? as usize;
    (bytes.get(start..start.checked_add(4)?)? == b"PE\0\0").then_some(())?;
    let short = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize);
    let (count, options) = (short(start + 6)?, short(start + 20)?);
    let header = start + 24;
    // The 15th entry of the directory table points at the .NET header.
    let table = header + if short(header)? == 0x20b { 112 } else { 96 };
    let managed = options > 112 && number(&bytes, table + 14 * 8).is_some_and(|address| address != 0);
    let name = |index: usize| {
        let name = bytes.get(header + options + index * 40..)?.get(..8)?;
        Some(String::from_utf8_lossy(name).trim_end_matches('\0').to_string())
    };
    Some(Pe { managed, sections: (0..count).map_while(name).collect() })
}

/// The product version that Windows shows in a file's properties.
pub fn product_version(path: &Path) -> Option<String> {
    let wide = "ProductVersion".chars().map(|c| format!(r"{c}\x00")).collect::<String>();
    let found = search(path, &format!(r"(?-u){wide}(?:\x00\x00)+((?:[0-9.]\x00)+)"))?;
    let version: String = found.get(1)?.iter().filter(|byte| **byte != 0).map(|byte| *byte as char).collect();
    Some(version.trim_end_matches(".0").to_string()).filter(|version| version.contains('.'))
}

/// A Godot game package, alone or at the end of a program.
#[derive(Debug, PartialEq)]
pub struct Pck {
    pub version: String,
    pub encrypted: bool,
}

pub fn pck(path: &Path) -> Option<Pck> {
    let start = match read_part(path, 0, 4)?.as_slice() {
        b"GDPC" => 0,
        _ => {
            let length = size(path);
            let tail = read_part(path, length.checked_sub(12)?, 12)?;
            tail.ends_with(b"GDPC").then(|| (length - 12).checked_sub(long(&tail, 0)?))??
        }
    };
    let header = read_part(path, start, 112)?;
    let format = header.starts_with(b"GDPC").then(|| number(&header, 4))??;
    let version = [8, 12, 16].map(|at| number(&header, at).unwrap_or_default().to_string()).join(".");
    let encrypted_list = format >= 2 && number(&header, 20)? & 1 == 1;
    let list = match format {
        0 | 1 => 84,
        2 => 96,
        _ => long(&header, 32)?,
    };
    let encrypted = encrypted_list || format >= 2 && encrypted_file(path, start.checked_add(list)?).unwrap_or(false);
    Some(Pck { version, encrypted })
}

/// Whether the list of files in a package marks any as encrypted.
fn encrypted_file(path: &Path, start: u64) -> Option<bool> {
    let list = read_part(path, start, 64 << 20)?;
    let mut at = 4;
    for _ in 0..number(&list, 0)? {
        // A name, then its place (8), size (8), checksum (16) and flags (4).
        at += 4 + number(&list, at)? as usize + 32;
        if number(&list, at)? & 1 == 1 {
            return Some(true);
        }
        at += 4;
    }
    Some(false)
}

/// Whether an Unreal package says that its list of files is encrypted.
pub fn pak_encrypted(path: &Path) -> bool {
    const LONGEST_FOOTER: u64 = 400;
    let length = size(path);
    let tail = read_part(path, length.saturating_sub(LONGEST_FOOTER), LONGEST_FOOTER as usize).unwrap_or_default();
    let magic = tail.windows(4).rposition(|part| part == 0x5A6F_12E1u32.to_le_bytes());
    magic.is_some_and(|at| at > 0 && tail[at - 1] == 1)
}

/// The same for the newer container files: a flag in the header of each `.utoc`.
pub fn utoc_encrypted(path: &Path) -> bool {
    let header = read_part(path, 0, 144).unwrap_or_default();
    header.starts_with(b"-==--==--==--==-") && header.get(80).is_some_and(|flags| flags & 2 == 2)
}

pub struct GameMaker {
    pub version: String,
    /// Holds code for GameMaker's own machine. Otherwise the code was compiled into the program.
    pub bytecode: bool,
}

pub fn gamemaker(path: &Path) -> Option<GameMaker> {
    let end = size(path);
    read_part(path, 0, 4)?.starts_with(b"FORM").then_some(())?;
    let (mut at, mut version, mut bytecode) = (8, None, false);
    while at + 8 <= end {
        let head = read_part(path, at, 8 + 60)?;
        let length = number(&head, 4)?;
        match head.get(..4)? {
            b"GEN8" => {
                let parts = [44, 48, 52, 56].into_iter().map(|field| Some(number(&head, 8 + field)?.to_string()));
                version = Some(parts.collect::<Option<Vec<_>>>()?.join("."));
            }
            b"CODE" => bytecode = length > 4,
            _ => {}
        }
        at += 8 + u64::from(length);
    }
    Some(GameMaker { version: version?, bytecode })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        file
    }

    fn numbers(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_le_bytes()).collect()
    }

    /// A package in format 2 with one file.
    fn package(list_flag: u32, file_flag: u32) -> Vec<u8> {
        let mut bytes = b"GDPC".to_vec();
        bytes.extend(numbers(&[2, 4, 2, 1, list_flag, 0, 0]));
        bytes.extend([0; 64]);
        bytes.extend(numbers(&[1, 4]));
        bytes.extend(b"a.gd");
        bytes.extend([0; 32]);
        bytes.extend(numbers(&[file_flag]));
        bytes
    }

    #[test]
    fn a_godot_package_is_found_alone_and_inside_a_program() {
        let plain = Some(Pck { version: "4.2.1".into(), encrypted: false });
        assert_eq!(pck(file(&package(0, 0)).path()), plain);
        let mut program = b"MZ a program ".to_vec();
        program.extend(package(0, 0));
        program.extend((package(0, 0).len() as u64).to_le_bytes());
        program.extend(b"GDPC");
        assert_eq!(pck(file(&program).path()), plain);
        assert!(pck(file(&package(1, 0)).path()).unwrap().encrypted);
        assert!(pck(file(&package(0, 1)).path()).unwrap().encrypted);
        assert_eq!(pck(file(b"MZ another program").path()), None);
    }

    #[test]
    fn cut_off_files_are_no_reason_to_crash() {
        let whole = package(0, 0);
        for end in 0..whole.len() {
            pck(file(&whole[..end]).path());
        }
        for bytes in
            [&b"MZ"[..], &[b"MZ".as_slice(), &[0xff; 200]].concat(), b"FORM\xff\xff\xff\xffGEN8\xff\xff\xff\xff"]
        {
            let file = file(bytes);
            assert!(pe(file.path()).is_none() && gamemaker(file.path()).is_none());
            assert!(!pak_encrypted(file.path()) && !utoc_encrypted(file.path()));
        }
    }

    #[test]
    fn a_gamemaker_file_says_its_version_and_kind_of_code() {
        let make = |code: u32| {
            let mut fields = vec![0; 11];
            fields.extend([2, 3, 7, 606, 0]);
            let mut bytes = b"FORM\0\0\0\0GEN8".to_vec();
            bytes.extend(numbers(&[64]));
            bytes.extend(numbers(&fields));
            bytes.extend(b"CODE");
            bytes.extend(numbers(&[code]));
            bytes.extend(vec![0; code as usize]);
            gamemaker(file(&bytes).path()).unwrap()
        };
        assert_eq!((make(40).version.as_str(), make(40).bytecode, make(4).bytecode), ("2.3.7.606", true, false));
    }

    #[test]
    fn an_encrypted_unreal_package_is_recognised() {
        let footer = |flag: u8| [&[0; 300][..], &[flag], &0x5A6F_12E1u32.to_le_bytes(), &[9; 200]].concat();
        assert!(pak_encrypted(file(&footer(1)).path()));
        assert!(!pak_encrypted(file(&footer(0)).path()));
    }
}
