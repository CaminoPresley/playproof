//! Names a compiled game's engine from its files, and finds where its code is.
use super::files::{Files, base, contains, parent, read_part, search, split};
use super::formats::{gamemaker, pak_encrypted, pck, pe, product_version, utoc_encrypted};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    UnityMono,
    UnityIl2cpp,
    /// Unity, but without the files that hold its code.
    Unity,
    Unreal,
    Godot,
    #[serde(rename = "gamemaker")]
    GameMaker,
    #[serde(rename = "monogame")]
    MonoGame,
    Love,
    Electron,
    #[serde(rename = "nwjs")]
    NwJs,
    Native,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::UnityMono => "Unity (Mono)",
            Self::UnityIl2cpp => "Unity (IL2CPP)",
            Self::Unity => "Unity",
            Self::Unreal => "Unreal Engine",
            Self::Godot => "Godot",
            Self::GameMaker => "GameMaker",
            Self::MonoGame => "MonoGame, FNA or XNA",
            Self::Love => "LÖVE",
            Self::Electron => "Electron (web game)",
            Self::NwJs => "NW.js (web game)",
            Self::Native => "native program, engine not recognised",
        }
    }
}

/// Where the game's code is.
pub enum Code {
    /// .NET libraries with the game's own code.
    Assemblies(Vec<PathBuf>),
    /// One program with all .NET libraries inside.
    Bundle(PathBuf),
    Il2cpp {
        binary: PathBuf,
        metadata: PathBuf,
    },
    /// A Godot package, and the game's .NET libraries if it has any.
    Pck(PathBuf, Vec<PathBuf>),
    Zip(PathBuf),
    Asar(PathBuf),
    Folder(PathBuf),
    /// There is none that can be recovered, and why.
    Nothing(&'static str),
}

pub struct Identity {
    pub kind: Kind,
    pub version: Option<String>,
    /// The files that gave it away.
    pub evidence: Vec<String>,
    pub code: Code,
    /// Encryption, DRM or anti-cheat. Any of it ends the inspection.
    pub protection: Vec<String>,
    pub notes: Vec<String>,
}

impl Identity {
    fn new(kind: Kind, evidence: &str, code: Code) -> Self {
        let evidence = vec![evidence.to_string()];
        Self { kind, version: None, evidence, code, protection: vec![], notes: vec![] }
    }
}

pub fn identify(files: &Files) -> Option<Identity> {
    let engines = [unity, unreal, godot, game_maker, love, mono_game, electron, nw_js, native];
    let mut found = engines.into_iter().find_map(|engine| engine(files))?;
    found.protection.extend(protection(files));
    Some(found)
}

fn unity(files: &Files) -> Option<Identity> {
    let main = files.named(&["globalgamemanagers", "data.unity3d", "mainData"]);
    let player = files.named(&["UnityPlayer.dll", "UnityPlayer.so", "UnityPlayer.dylib"]);
    let engine = files.named(&["UnityEngine.dll", "UnityEngine.CoreModule.dll"]);
    let evidence = main.or(engine).or(player)?;
    let mut found = Identity::new(Kind::Unity, evidence, Code::Nothing("no folder with the game's code was found"));
    found.evidence.extend(player.filter(|player| *player != evidence).map(String::from));
    found.version = main.and_then(|main| {
        let start = read_part(&files.path(main), 0, 4096)?;
        let text = regex::bytes::Regex::new(r"(?-u)\d{1,4}\.\d+\.\d+[abfp]\d+").expect("a fixed pattern");
        text.find(&start).map(|version| String::from_utf8_lossy(version.as_bytes()).into_owned())
    });

    if let Some(metadata) = files.named(&["global-metadata.dat"]) {
        found.kind = Kind::UnityIl2cpp;
        found.evidence.push(metadata.into());
        let path = files.path(metadata);
        if read_part(&path, 0, 4).is_none_or(|start| start != 0xFAB1_1BAFu32.to_le_bytes()) {
            found.protection.push(format!("{} is encrypted or scrambled", base(metadata)));
        }
        let binary = files.named(&["GameAssembly.dll", "GameAssembly.so", "GameAssembly.dylib", "libil2cpp.so"]);
        found.code = match binary {
            Some(binary) => Code::Il2cpp { binary: files.path(binary), metadata: path },
            None => Code::Nothing("GameAssembly, the library with the game's code, is missing"),
        };
        return Some(found);
    }
    let Some(library) = files.named(&["Assembly-CSharp.dll"]).or(engine) else { return Some(found) };
    found.kind = Kind::UnityMono;
    if library != evidence {
        found.evidence.push(library.into());
    }
    let (own, locked) = assemblies(files, parent(library));
    found.protection.extend(locked.into_iter().map(|name| format!("{name} is encrypted: it is not a .NET library")));
    found.code = some_assemblies(own);
    Some(found)
}

fn some_assemblies(own: Vec<PathBuf>) -> Code {
    if own.is_empty() {
        return Code::Nothing("only libraries of the engine and of others were found, no code of the game itself");
    }
    Code::Assemblies(own)
}

/// The .NET libraries in a folder that look like the game's own, and those of the game that are not readable .NET.
fn assemblies(files: &Files, folder: &str) -> (Vec<PathBuf>, Vec<String>) {
    let (mut own, mut locked) = (vec![], vec![]);
    for file in files.within(folder) {
        let (stem, ending) = split(base(file));
        if !["dll", "exe"].contains(&ending.as_str()) || is_library(&stem) {
            continue;
        }
        let path = files.path(file);
        if pe(&path).is_some_and(|pe| pe.managed) {
            own.push(path);
        } else if stem.starts_with("Assembly-CSharp") {
            locked.push(base(file).into());
        }
    }
    (own, locked)
}

/// Libraries of engines, systems and well-known others: not the game's own code.
pub fn is_library(name: &str) -> bool {
    const FAMILIES: [&str; 28] = [
        "System",
        "Microsoft",
        "Mono",
        "Unity",
        "UnityEngine",
        "UnityEditor",
        "MonoGame",
        "FNA",
        "Newtonsoft",
        "NVorbis",
        "SharpDX",
        "SDL2",
        "SDL2-CS",
        "Steamworks",
        "com",
        "Facepunch",
        "DOTween",
        "DOTweenPro",
        "0Harmony",
        "ICSharpCode",
        "I18N",
        "nunit",
        "GodotSharp",
        "GodotSharpEditor",
        "FSharp",
        "FMODUnity",
        "OpenTK",
        "Lidgren",
    ];
    const WHOLE: [&str; 9] = [
        "mscorlib",
        "netstandard",
        "WindowsBase",
        "Accessibility",
        "Assembly-CSharp-Editor",
        "createdump",
        "PresentationCore",
        "PresentationFramework",
        "__Generated",
    ];
    let family = name.split('.').next().unwrap_or(name);
    FAMILIES.contains(&family) || WHOLE.contains(&name)
}

fn unreal(files: &Files) -> Option<Identity> {
    let packages = || ["pak", "utoc"].into_iter().flat_map(|ending| files.ending(ending));
    let package = packages().find(|path| path.to_ascii_lowercase().contains("content/paks/"));
    let programs = files.programs();
    let shipping = programs.iter().copied().find(|path| {
        let name = split(base(path)).0;
        path.contains("Binaries/") && (name.ends_with("-Shipping") || package.is_some())
    });
    let evidence = package.or(shipping)?;
    let why = "Unreal compiles C++ to machine code and packs Blueprints into its own packages, so there is no source \
               code to recover. Scan the game's project instead";
    let mut found = Identity::new(Kind::Unreal, evidence, Code::Nothing(why));
    if let Some(program) = shipping.or(programs.first().copied()) {
        if program != evidence {
            found.evidence.push(program.into());
        }
        // `++UE5+Release-5.3`, in one or two bytes for each letter.
        let pattern = r"(?-u)\+\x00?\+\x00?U\x00?E\x00?\d\x00?\+\x00?R\x00?e\x00?l\x00?e\x00?a\x00?s\x00?e\x00?-\x00?((?:[0-9.]\x00?)+)";
        found.version = search(&files.path(program), pattern).and_then(|groups| {
            let version = groups.get(1)?.iter().filter(|byte| **byte != 0).map(|byte| *byte as char).collect();
            Some(version)
        });
    }
    let locked = packages().find(|path| {
        let file = files.path(path);
        if path.ends_with("pak") { pak_encrypted(&file) } else { utoc_encrypted(&file) }
    });
    found.protection.extend(locked.map(|path| format!("{} is encrypted", base(path))));
    Some(found)
}

fn godot(files: &Files) -> Option<Identity> {
    let (file, package) =
        files.ending("pck").chain(files.programs()).find_map(|path| Some((path, pck(&files.path(path))?)))?;
    let (mut own, mut dotnet) = (vec![], None);
    if let Some(library) = files.named(&["GodotSharp.dll"]) {
        own = assemblies(files, parent(library)).0;
        dotnet = Some(library.to_string());
    }
    let mut found = Identity::new(Kind::Godot, file, Code::Pck(files.path(file), own));
    found.version = Some(package.version);
    found.evidence.extend(dotnet);
    if package.encrypted {
        found.protection.push(format!("the game package in {} is encrypted", base(file)));
    }
    Some(found)
}

fn game_maker(files: &Files) -> Option<Identity> {
    let file = files.named(&["data.win", "game.unx", "game.ios", "game.droid"])?;
    let data = gamemaker(&files.path(file))?;
    let why = if data.bytecode {
        "the code is there as GameMaker bytecode, and playproof has no tool that turns it back into GML. Scan the \
         game's project instead"
    } else {
        "the code was compiled to machine code (YYC), so there is none to recover. Scan the game's project instead"
    };
    let mut found = Identity::new(Kind::GameMaker, file, Code::Nothing(why));
    found.version = Some(data.version);
    found.notes.push("newer GameMaker versions no longer write their exact version into the game".into());
    Some(found)
}

fn love(files: &Files) -> Option<Identity> {
    let engine = files.all.iter().map(String::as_str).find(|path| {
        let name = base(path).to_ascii_lowercase();
        name == "love.dll" || name.starts_with("liblove") || path.contains("love.framework/")
    });
    let has_main = |path: &&str| super::archive::zip_has(&files.path(path), "main.lua");
    let game = files.ending("love").find(has_main);
    // A finished game is often the engine's program with the game's zip behind it.
    let game = game.or_else(|| engine.and_then(|_| files.programs().into_iter().find(has_main)));
    let evidence = game.or(engine)?;
    let code = match game {
        Some(game) => Code::Zip(files.path(game)),
        None => Code::Nothing("the engine is here, but no game (.love file) was found with it"),
    };
    let mut found = Identity::new(Kind::Love, evidence, code);
    found.evidence.extend(engine.filter(|engine| *engine != evidence).map(String::from));
    found.version = engine.and_then(|engine| product_version(&files.path(engine)));
    Some(found)
}

fn mono_game(files: &Files) -> Option<Identity> {
    const FRAMEWORKS: [&str; 4] =
        ["MonoGame.Framework.dll", "FNA.dll", "Microsoft.Xna.Framework.dll", "Microsoft.Xna.Framework.Game.dll"];
    if let Some(library) = files.named(&FRAMEWORKS) {
        let (own, _) = assemblies(files, parent(library));
        let mut found = Identity::new(Kind::MonoGame, library, some_assemblies(own));
        found.version = product_version(&files.path(library));
        return Some(found);
    }
    // .NET can pack a whole game into one program. Its list of files stays readable.
    let bundle = files.programs().into_iter().find(|path| {
        let path = files.path(path);
        is_bundle(&path) && FRAMEWORKS.iter().any(|name| contains(&path, name))
    })?;
    Some(Identity::new(Kind::MonoGame, bundle, Code::Bundle(files.path(bundle))))
}

/// The mark that .NET leaves in a program with other files inside.
fn is_bundle(path: &std::path::Path) -> bool {
    let mark = r"(?-u)\x8b\x12\x02\xb9\x6a\x61\x20\x38\x72\x7b\x93\x02\x14\xd7\xa0\x32\x13\xf5\xb9\xe6\xef\xae\x33\x18";
    search(path, mark).is_some()
}

/// The folder of a web game that is not packed.
fn web_folder(files: &Files, about: &str) -> Code {
    Code::Folder(files.path(parent(about)))
}

fn electron(files: &Files) -> Option<Identity> {
    let asar = files.ending("asar").find(|path| base(path).eq_ignore_ascii_case("app.asar"));
    let asar = asar.or_else(|| files.chosen.as_deref().filter(|path| path.ends_with(".asar")));
    let folder = files
        .all
        .iter()
        .map(String::as_str)
        .find(|path| path.to_ascii_lowercase().ends_with("resources/app/package.json"));
    let code = match (asar, folder) {
        (Some(asar), _) => Code::Asar(files.path(asar)),
        (None, Some(about)) => web_folder(files, about),
        (None, None) => return None,
    };
    let mut found = Identity::new(Kind::Electron, asar.or(folder)?, code);
    let wanted = r"Electron/(\d+\.\d+\.\d+)";
    let framework = files.named(&["Electron Framework"]);
    let engine = framework.into_iter().chain(files.programs());
    let version = engine.filter_map(|path| search(&files.path(path), wanted)).next();
    found.version = version.and_then(|groups| String::from_utf8(groups.get(1)?.clone()).ok());
    Some(found)
}

fn nw_js(files: &Files) -> Option<Identity> {
    let package = files.named(&["package.nw"]).or_else(|| files.ending("nw").next());
    let engine = files.named(&["nw.dll", "libnw.so", "nw_100_percent.pak", "nwjs Framework"]);
    // Without the engine, a package.json says nothing about a compiled game.
    let about = engine.and_then(|_| files.named(&["package.json"]));
    let code = match (package, about) {
        (Some(package), _) => Code::Zip(files.path(package)),
        (None, Some(about)) => web_folder(files, about),
        // The package can also lie behind the program, as with LÖVE.
        (None, None) => {
            let program = files
                .programs()
                .into_iter()
                .find(|path| engine.is_some() && super::archive::zip_has(&files.path(path), "package.json"))?;
            Code::Zip(files.path(program))
        }
    };
    let mut found = Identity::new(Kind::NwJs, engine.or(package)?, code);
    found.evidence.extend(package.or(about).filter(|it| Some(*it) != engine).map(String::from));
    found.version = files.named(&["nw.dll"]).and_then(|path| product_version(&files.path(path)));
    Some(found)
}

fn native(files: &Files) -> Option<Identity> {
    let program = files.programs().first().copied()?.to_string();
    let why = "it is machine code, and turning that back into source would be guesswork. Scan the game's own source \
               instead, or measure it with bench";
    Some(Identity::new(Kind::Native, &program, Code::Nothing(why)))
}

/// Copy protection and anti-cheat that can be seen from the files.
fn protection(files: &Files) -> Vec<String> {
    const ANTI_CHEAT: [(&str, &str); 9] = [
        ("easyanticheat", "Easy Anti-Cheat"),
        ("start_protected_game", "Easy Anti-Cheat"),
        ("battleye", "BattlEye"),
        ("beservice", "BattlEye"),
        ("gameguard", "nProtect GameGuard"),
        ("xigncode", "XIGNCODE3"),
        ("equ8", "EQU8"),
        ("pnkbstr", "PunkBuster"),
        ("anticheatexpert", "Anti-Cheat Expert"),
    ];
    const DRM: [(&str, &str); 6] = [
        (".bind", "Steam DRM"),
        (".vmp", "VMProtect"),
        (".themida", "Themida"),
        (".winlice", "WinLicense"),
        (".enigma", "Enigma Protector"),
        (".securom", "SecuROM"),
    ];
    let mut found = vec![];
    for file in &files.all {
        for part in file.to_ascii_lowercase().split('/') {
            let hits = ANTI_CHEAT.iter().filter(|(start, _)| part.starts_with(start));
            found.extend(hits.map(|(_, name)| format!("{name} (anti-cheat)")));
        }
    }
    let game_library = files.named(&["GameAssembly.dll"]);
    for program in files.ending("exe").chain(game_library) {
        for section in pe(&files.path(program)).map(|pe| pe.sections).unwrap_or_default() {
            let hits = DRM.iter().filter(|(start, _)| section.to_ascii_lowercase().starts_with(start));
            found.extend(hits.map(|(_, name)| format!("{name} in {}", base(program))));
        }
    }
    found.sort();
    found.dedup();
    found
}
