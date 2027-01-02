//! Recovering code with the helper tools. One test, because it sets PLAYPROOF_HOME and PATH for this whole process.
//! It uses a stand-in for each tool, then the real tools where they are installed.
use playproof::inspect::{Kind, Report, Trust, inspect};
use playproof::project::Project;
use playproof::{Context, scan};
use std::path::Path;
use std::process::Command;

fn scanner(project: &Project) -> anyhow::Result<scan::Report> {
    let files = ignore::Walk::new(&project.root).flatten().filter(|entry| entry.path().is_file()).count();
    Ok(scan::Report { project: project.clone(), findings: vec![], files, skipped: vec![] })
}

fn recover(game: &Path, out: &Path) -> Report {
    inspect(game, Some(out), &scanner, &Context::default()).unwrap()
}

/// The smallest Windows library that says it holds .NET code.
fn library() -> Vec<u8> {
    let mut bytes = vec![0; 1024];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c] = 0x80;
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x94] = 240;
    bytes[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
    bytes[0x98 + 112 + 14 * 8] = 1;
    bytes
}

fn unity_game(folder: &Path, library: &[u8]) {
    let data = folder.join("A_Data/Managed");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(folder.join("A_Data/globalgamemanagers"), b"\0\0\0\x002021.3.5f1\0").unwrap();
    std::fs::write(data.join("Assembly-CSharp.dll"), library).unwrap();
    std::fs::write(data.join("UnityEngine.dll"), library).unwrap();
}

fn has(programs: &[&str]) -> bool {
    let missing: Vec<_> = programs.iter().filter(|name| which::which(name).is_err()).collect();
    if !missing.is_empty() {
        eprintln!("skipped the part with real tools: {missing:?} not installed");
    }
    missing.is_empty()
}

#[test]
fn helper_tools_recover_code() {
    real_ilspycmd();
    real_gdre_tools();
    stand_ins();
}

fn stand_ins() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path().join("game");
    unity_game(&game, &library());
    // SAFETY: this is the only test in this process, and no other thread is running.
    unsafe {
        std::env::set_var("PLAYPROOF_HOME", temp.path());
        std::env::set_var("PATH", "");
    }
    let report = recover(&game, &temp.path().join("none"));
    assert_eq!((report.engine, report.trust), (Kind::UnityMono, Trust::None), "{report:?}");
    assert!(report.skipped[0].why.contains("Install it with: dotnet tool install"), "{report:?}");
    assert!(!temp.path().join("none").exists());

    let hint = inspect(&game, None, &scanner, &Context::default()).unwrap();
    assert!(hint.notes[0].contains("--output") && hint.notes[0].contains("ilspycmd"), "{hint:?}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let tool = |name: &str, script: &str| {
            let path = temp.path().join("tools").join(name).join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        };
        // Writes its arguments where the decompiled code goes, and leaves a file where it runs.
        tool("ilspycmd", "echo \"// $*\" > \"$4/Player.cs\"; echo x > ran-here");
        let out = temp.path().join("out");
        let report = recover(&game, &out);
        assert_eq!((report.trust, report.scanned), (Trust::NearOriginal, true), "{report:?}");
        let recovered = report.recovered.unwrap();
        assert_eq!((recovered.files, recovered.tools), (1, vec!["ilspycmd".to_string()]));
        // Only the game's own library, and never from inside the game's folder.
        assert!(out.join("Assembly-CSharp/Player.cs").exists() && !out.join("UnityEngine").exists());
        assert!(out.join("ran-here").exists() && !game.join("ran-here").exists());

        tool("ilspycmd", "echo 'it broke' >&2; exit 3");
        let report = recover(&game, &temp.path().join("broken"));
        assert!(report.recovered.is_none() && report.skipped[0].why.contains("it broke"), "{report:?}");

        let data = temp.path().join("il2cpp/A_Data");
        std::fs::create_dir_all(data.join("il2cpp_data/Metadata")).unwrap();
        std::fs::write(data.join("globalgamemanagers"), b"\0\0\0\x002021.3.5f1\0").unwrap();
        let metadata = data.join("il2cpp_data/Metadata/global-metadata.dat");
        std::fs::write(metadata, 0xFAB1_1BAFu32.to_le_bytes()).unwrap();
        std::fs::write(temp.path().join("il2cpp/GameAssembly.dll"), library()).unwrap();
        let script = "for one in Assembly-CSharp UnityEngine.UI; do\n\
                      /bin/mkdir -p \"${10}/DiffableCs/$one\"; echo \"$6\" > \"${10}/DiffableCs/$one/A.cs\"\ndone";
        tool("cpp2il", script);
        let out = temp.path().join("out2");
        let report = recover(&temp.path().join("il2cpp"), &out);
        assert_eq!((report.engine, report.trust), (Kind::UnityIl2cpp, Trust::NamesAndStructure), "{report:?}");
        assert_eq!(std::fs::read_to_string(out.join("DiffableCs/Assembly-CSharp/A.cs")).unwrap(), "2021.3.5f1\n");
        assert!(!out.join("DiffableCs/UnityEngine.UI").exists());
    }
}

/// Builds a tiny library with the real .NET, and decompiles it with the real ILSpy.
fn real_ilspycmd() {
    if !has(&["dotnet", "ilspycmd"]) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let version = Command::new("dotnet").arg("--version").output().unwrap();
    let version = String::from_utf8_lossy(&version.stdout).split('.').next().unwrap().to_string();
    let project = format!(
        "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net{version}.0</TargetFramework>\
         </PropertyGroup></Project>"
    );
    std::fs::write(source.join("Assembly-CSharp.csproj"), project).unwrap();
    std::fs::write(source.join("Player.cs"), "public class Player { public static int coins; void Add() => coins++; }")
        .unwrap();
    let built = Command::new("dotnet").args(["build", "-o", "built"]).current_dir(&source).output().unwrap();
    assert!(built.status.success(), "{built:?}");
    let game = temp.path().join("game");
    unity_game(&game, &std::fs::read(source.join("built/Assembly-CSharp.dll")).unwrap());
    let report = recover(&game, &temp.path().join("out"));
    let code = std::fs::read_to_string(temp.path().join("out/Assembly-CSharp/Player.cs")).unwrap();
    assert!(code.contains("coins++"), "{report:?} {code}");
}

/// Exports a tiny game with the real Godot, and recovers it with the real gdsdecomp.
fn real_gdre_tools() {
    if !has(&["godot", "gdre_tools"]) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let preset = "[preset.0]\nname=\"win\"\nplatform=\"Windows Desktop\"\nexport_filter=\"all_resources\"\n\
                  script_export_mode=2\n[preset.0.options]\n";
    for (name, text) in [
        ("project.godot", "config_version=5\n[application]\nconfig/name=\"Tiny\"\n"),
        ("export_presets.cfg", preset),
        ("player.gd", "extends Node\nvar coins = 0\nfunc _process(_delta):\n\tcoins += 1\n"),
    ] {
        std::fs::write(source.join(name), text).unwrap();
    }
    let game = temp.path().join("game");
    std::fs::create_dir(&game).unwrap();
    let exported = Command::new("godot")
        .args(["--headless", "--path"])
        .arg(&source)
        .args(["--export-pack", "win"])
        .arg(game.join("Tiny.pck"))
        .output()
        .unwrap();
    assert!(game.join("Tiny.pck").exists(), "{exported:?}");
    let report = recover(&game, &temp.path().join("out"));
    assert_eq!((report.engine, report.trust), (Kind::Godot, Trust::NearOriginal), "{report:?}");
    let code = std::fs::read_to_string(temp.path().join("out/player.gd")).unwrap();
    assert!(code.contains("coins += 1"), "{report:?} {code}");
}
