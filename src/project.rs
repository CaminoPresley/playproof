//! What kind of game a folder holds, and which files are its own code.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    Unity,
    Unreal,
    Godot,
    Bevy,
    GameMaker,
    Roblox,
    MonoGame,
    Love,
    Web,
    /// Anything else with code we can read.
    Custom,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub root: PathBuf,
    pub engine: Engine,
    /// The engine's version, when the project files say it.
    #[serde(default)]
    pub engine_version: Option<String>,
}

impl Project {
    pub fn open(root: &Path) -> Result<Self> {
        bail!("not built yet: {}", root.display())
    }
}
