//! Naming engines and recovering code without any helper tool, from made-up games.
use playproof::inspect::{Kind, Report, Trust, inspect};
use playproof::project::{Engine, Project};
use playproof::report::{Category, Finding, Severity};
use playproof::{Context, scan};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Game(tempfile::TempDir);

impl Game {
    fn new(files: &[(&str, &[u8])]) -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        for (path, content) in files {
            let path = game.0.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        game
    }

    fn path(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn out(&self) -> PathBuf {
        self.0.path().join("out")
    }

    fn look(&self) -> Report {
        inspect(&self.path(), None, &scanner, &Context::default()).unwrap()
    }

    fn recover(&self) -> Report {
        inspect(&self.path(), Some(&self.out()), &scanner, &Context::default()).unwrap()
    }
}

/// Stands in for `scan::scan`: one finding for each recovered file that has `coins` in it.
fn scanner(project: &Project) -> anyhow::Result<scan::Report> {
    let (mut findings, mut files) = (vec![], 0);
    for entry in ignore::Walk::new(&project.root).flatten().filter(|entry| entry.path().is_file()) {
        files += 1;
        if std::fs::read_to_string(entry.path()).is_ok_and(|text| text.contains("coins")) {
            let file = entry.path().strip_prefix(&project.root)?.to_string_lossy().replace('\\', "/");
            findings.push(Finding {
                rule: "coins".into(),
                category: Category::Bug,
                severity: Severity::Low,
                message: "coins".into(),
                help: None,
                file,
                line: 1,
                column: 1,
                snippet: String::new(),
                source: "test".into(),
                id: String::new(),
            });
        }
    }
    Ok(scan::Report { project: project.clone(), findings, files, skipped: vec![] })
}

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// An Electron archive whose list of files is this JSON.
fn asar(list: &str, data: &str) -> Vec<u8> {
    let padded = list.len().next_multiple_of(4);
    let mut bytes = vec![];
    for number in [4, padded + 8, padded + 4, list.len()] {
        bytes.extend((number as u32).to_le_bytes());
    }
    bytes.extend(list.as_bytes());
    bytes.extend(vec![0; padded - list.len()]);
    bytes.extend(data.as_bytes());
    bytes
}

/// A Windows program with one section of this name.
fn program(section: &str) -> Vec<u8> {
    let mut bytes = vec![0; 1024];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c] = 0x80;
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x86] = 1;
    bytes[0x94] = 240;
    bytes[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
    let name = 0x98 + 240;
    bytes[name..name + section.len()].copy_from_slice(section.as_bytes());
    bytes
}

const UNITY: &[u8] = b"\0\0\0\x16\0\0\0\x002021.3.5f1\0rest";
const METADATA: &[u8] = &[0xaf, 0x1b, 0xb1, 0xfa, 29, 0, 0, 0];

#[test]
fn engines_and_versions_are_named_from_files() {
    let plain = program(".text");
    let mut shipping = plain.clone();
    shipping.extend("++UE5+Release-5.3-CL-1".encode_utf16().flat_map(u16::to_le_bytes));
    let mut electron = plain.clone();
    electron.extend(b"Chrome/120 Electron/28.1.0 Safari");
    let mut gamemaker = b"FORM\0\0\0\0GEN8\x40\0\0\0".to_vec();
    gamemaker.extend([0; 44]);
    gamemaker.extend([2u32, 3, 7, 606, 0].iter().flat_map(|part| part.to_le_bytes()));
    let app = asar(r#"{"files":{}}"#, "");
    let cases: [(Kind, Option<&str>, Game); 9] = [
        (
            Kind::UnityMono,
            Some("2021.3.5f1"),
            Game::new(&[("game/A_Data/globalgamemanagers", UNITY), ("game/A_Data/Managed/UnityEngine.dll", &plain)]),
        ),
        (
            Kind::UnityIl2cpp,
            Some("2021.3.5f1"),
            Game::new(&[
                ("game/A.app/Contents/Resources/Data/globalgamemanagers", UNITY),
                ("game/A.app/Contents/Resources/Data/il2cpp_data/Metadata/global-metadata.dat", METADATA),
                ("game/A.app/Contents/Frameworks/GameAssembly.dylib", b"x"),
            ]),
        ),
        (
            Kind::Unreal,
            Some("5.3"),
            Game::new(&[
                ("game/A/Content/Paks/A-Windows.pak", b"x"),
                ("game/A/Binaries/Win64/A-Win64-Shipping.exe", &shipping),
            ]),
        ),
        (Kind::GameMaker, Some("2.3.7.606"), Game::new(&[("game/data.win", &gamemaker), ("game/A.exe", &plain)])),
        (Kind::MonoGame, None, Game::new(&[("game/MonoGame.Framework.dll", &plain), ("game/A.exe", &plain)])),
        (Kind::Love, None, Game::new(&[("game/A.exe", &plain), ("game/love.dll", &plain)])),
        (Kind::Electron, Some("28.1.0"), Game::new(&[("game/A.exe", &electron), ("game/resources/app.asar", &app)])),
        (
            Kind::NwJs,
            None,
            Game::new(&[("game/nw.dll", &plain), ("game/package.json", b"{}"), ("game/www/js/main.js", b"coins")]),
        ),
        (Kind::Native, None, Game::new(&[("game/A.exe", &plain)])),
    ];
    for (kind, version, game) in &cases {
        let report = game.look();
        assert_eq!((report.engine, report.version.as_deref()), (*kind, *version), "{report:?}");
        assert!(!report.evidence.is_empty() && report.protection.is_empty(), "{report:?}");
        assert!(report.recovered.is_none() && !report.scanned, "{report:?}");
    }
}

#[test]
fn protection_ends_the_inspection() {
    let plain = program(".text");
    let love = zip(&[("main.lua", "coins = 1")]);
    let with = |path: &str, content: &[u8]| Game::new(&[("game/a.love", &love), (path, content)]);
    let cases = [
        ("Easy Anti-Cheat", with("game/EasyAntiCheat/EasyAntiCheat_Setup.exe", &plain)),
        ("BattlEye", with("game/BattlEye/BEClient_x64.dll", &plain)),
        ("Steam DRM", with("game/A.exe", &program(".bind"))),
        ("VMProtect", with("game/A.exe", &program(".vmp0"))),
        (
            "global-metadata.dat is encrypted",
            Game::new(&[
                ("game/A_Data/globalgamemanagers", UNITY),
                ("game/A_Data/il2cpp_data/Metadata/global-metadata.dat", b"scrambled"),
                ("game/GameAssembly.dll", &plain),
            ]),
        ),
        (
            "Assembly-CSharp.dll is encrypted",
            Game::new(&[("game/A_Data/globalgamemanagers", UNITY), ("game/A_Data/Managed/Assembly-CSharp.dll", b"??")]),
        ),
    ];
    for (protection, game) in &cases {
        let report = game.recover();
        assert!(report.protection.iter().any(|it| it.contains(protection)), "{protection}: {report:?}");
        assert!(report.recovered.is_none() && !report.scanned && report.trust == Trust::None, "{report:?}");
        assert!(!game.out().exists(), "{protection}: nothing may be written");
    }
}

#[test]
fn a_love_game_gives_its_own_source() {
    let source =
        zip(&[("main.lua", "coins = 1"), ("lib/a.lua", "x = 1"), ("cat.png", "coins"), ("../up.lua", "coins")]);
    let mut fused = program(".text");
    fused.extend(&source);
    let game = Game::new(&[("game/A.exe", &fused), ("game/love.dll", &program(".text"))]);
    let report = game.recover();
    assert_eq!((report.engine, report.trust), (Kind::Love, Trust::Original), "{report:?}");
    assert_eq!((report.recovered.unwrap().files, report.files, report.scanned), (2, 2, true));
    assert_eq!(report.findings.iter().map(|it| it.file.as_str()).collect::<Vec<_>>(), ["main.lua"]);
    assert!(!game.0.path().join("up.lua").exists());
}

#[test]
fn lua_bytecode_is_not_passed_off_as_source() {
    let game = Game::new(&[("game/a.love", &zip(&[("main.lua", "\u{1b}LJ coins")]))]);
    let report = game.recover();
    assert!(report.recovered.is_none() && !report.scanned, "{report:?}");
    assert!(report.skipped.iter().any(|it| it.why.contains("bytecode")), "{report:?}");
}

#[test]
fn a_web_game_gives_its_own_source() {
    let list = r#"{"files":{
        "main.js":{"size":5,"offset":"0"},
        "..":{"files":{"evil.js":{"size":5,"offset":"0"}}},
        "node_modules":{"files":{"x.js":{"size":5,"offset":"0"}}},
        "big.js":{"size":5,"unpacked":true},
        "huge.js":{"size":999999999999,"offset":"5"},
        "broken.js":{"size":5,"offset":"99999999999999"}}}"#;
    let app = asar(list, "coins-rest");
    let game = Game::new(&[("game/resources/app.asar", &app), ("game/resources/app.asar.unpacked/big.js", b"coins!")]);
    let report = game.recover();
    assert_eq!((report.engine, report.trust), (Kind::Electron, Trust::Original), "{report:?}");
    let mut found: Vec<_> = report.findings.iter().map(|it| it.file.as_str()).collect();
    found.sort();
    assert_eq!(found, ["big.js", "main.js"], "{report:?}");
    assert_eq!(std::fs::read_to_string(game.out().join("main.js")).unwrap(), "coins");
    assert!(!game.0.path().join("evil.js").exists());

    // What lies next to the archive can be missing, or a link to somebody's other files.
    let game = Game::new(&[("game/resources/app.asar", &app), ("private/big.js", b"secret")]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(game.0.path().join("private"), game.path().join("resources/app.asar.unpacked")).unwrap();
    let report = game.recover();
    assert!(!game.out().join("big.js").exists());
    assert!(report.skipped.iter().any(|it| it.what.contains("big.js")), "{report:?}");

    let broken =
        Game::new(&[("game/resources/app.asar", b"\x04\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff")]);
    let report = broken.recover();
    assert!(report.recovered.is_none() && !report.skipped.is_empty(), "{report:?}");
}

#[test]
fn honest_about_what_cannot_be_recovered() {
    let program = program(".text");
    for files in [&[("game/A.exe", &program[..])][..], &[("game/A/Content/Paks/A.pak", b"x"), ("game/A.exe", &program)]]
    {
        let game = Game::new(files);
        let report = game.recover();
        assert!(report.recovered.is_none() && report.findings.is_empty(), "{report:?}");
        assert!(report.skipped.iter().any(|it| it.why.contains("machine code")), "{report:?}");
        assert!(!game.out().exists());
    }
}

#[test]
fn one_program_is_not_confused_with_its_neighbour() {
    let plain = program(".text");
    let game = Game::new(&[
        ("game/Other.exe", &plain),
        ("game/Other_Data/globalgamemanagers", UNITY),
        ("game/Mine.exe", &plain),
    ]);
    let kind = |name: &str| inspect(&game.path().join(name), None, &scanner, &Context::default()).unwrap().engine;
    assert_eq!((kind("Mine.exe"), kind("Other.exe")), (Kind::Native, Kind::Unity));
}

#[test]
fn the_engine_reaches_the_scanner() {
    let game = Game::new(&[("game/a.love", &zip(&[("main.lua", "x = 1")]))]);
    let scanner = |project: &Project| {
        assert_eq!(project.engine, Engine::Love);
        anyhow::bail!("the scanner is away")
    };
    let report = inspect(&game.path(), Some(&game.out()), &scanner, &Context::default()).unwrap();
    assert!(!report.scanned && report.skipped[0].why.contains("the scanner is away"), "{report:?}");
}

fn cli(args: &[&Path]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_playproof")).args(["--json", "inspect"]).args(args).output().unwrap();
    (output.status.code(), String::from_utf8(output.stdout).unwrap())
}

#[test]
fn the_command_line_keeps_games_and_folders_safe() {
    let game = Game::new(&[("game/a.love", &zip(&[("main.lua", "x = 1")])), ("full/mine.txt", b"keep")]);
    let output = Path::new("--output");
    let (code, text) = cli(&[&game.path()]);
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(text.matches("games you own or may test").count(), 1, "{text}");

    let (code, text) = cli(&[&game.path(), output, &game.0.path().join("full")]);
    assert!(code == Some(2) && text.contains("is not empty"), "{text}");
    let (code, text) = cli(&[&game.path(), output, &game.path().join("new/out")]);
    assert!(code == Some(2) && text.contains("outside"), "{text}");
    assert!(!game.path().join("new").exists());

    let (code, text) = cli(&[&game.path(), output, &game.out()]);
    assert!(code == Some(0) && game.out().join("main.lua").exists(), "{text}");
    let (code, text) = cli(&[&game.0.path().join("full")]);
    assert!(code == Some(2) && text.contains("no compiled game"), "{text}");
}
