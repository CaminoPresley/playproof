//! The working extension that `playproof ext new` makes.
use super::manifest::{self, API};
use crate::tools;
use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    /// Compiled to one fast program. Needs cargo
    Rust,
    Python,
    Node,
}

#[derive(Serialize)]
pub struct Made {
    pub name: String,
    pub language: Language,
    pub folder: PathBuf,
    pub files: Vec<String>,
    /// What to do now, one step each.
    pub next: Vec<String>,
}

const CARGO: &str = r#"[package]
name = "NAME"
version = "0.1.0"
edition = "2024"

[dependencies]
serde_json = "1"

# Keeps cargo from looking for a workspace in the folders above.
[workspace]
"#;

const MANIFEST: &str = r#"name = "NAME"
version = "0.1.0"
api = API
description = "Reports FIXME notes left in the code (starter: change me)"
# The program to start, from this folder. On Windows playproof adds .exe by itself.
command = COMMAND
# Any of "scan", "metrics" and "command".
provides = ["scan", "command"]
# Seconds one answer may take.
timeout = 120
"#;

pub fn create(extensions: &Path, name: &str, language: Language) -> Result<Made> {
    manifest::check_name(name)?;
    let folder = extensions.join(name);
    ensure!(!folder.exists(), "{} exists already", folder.display());
    let binary = format!("[\"bin/{name}\"]");
    let (command, main, code, needs) = match language {
        Language::Rust => (binary.as_str(), "src/main.rs", include_str!("starters/main.rs.txt"), "cargo"),
        Language::Python => (r#"["python", "main.py"]"#, "main.py", include_str!("starters/main.py"), "python"),
        Language::Node => (r#"["node", "main.mjs"]"#, "main.mjs", include_str!("starters/main.mjs"), "node"),
    };
    let about = MANIFEST.replace("API", &API.to_string()).replace("COMMAND", command);
    let mut files = vec![(manifest::FILE, about.as_str()), (main, code)];
    if language == Language::Rust {
        files.push(("Cargo.toml", CARGO));
    }
    for (path, text) in &files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().context("no folder")?)
            .and_then(|()| std::fs::write(&path, text.replace("NAME", name)))
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    let mut next = vec![
        format!("change {}", folder.join(main).display()),
        format!("./build-extension.sh {name}   (Windows: .\\build-extension.ps1 {name})"),
        format!("playproof ext check {name}"),
        format!("playproof ext run --project <game folder> {name}"),
    ];
    if manifest::interpreter(needs).is_none() {
        next.insert(0, format!("install {needs}: it was not found on this computer"));
    }
    let files = files.iter().map(|(path, _)| path.to_string()).collect();
    Ok(Made { name: name.into(), language, folder: tools::plain(folder), files, next })
}
