//! playproof: finds bugs, race conditions and slow spots in games, and judges whether a change helped.
pub mod bench;
pub mod config;
pub mod extensions;
pub mod improve;
pub mod inspect;
pub mod mcp;
pub mod project;
pub mod report;
pub mod scan;
pub mod score;
pub mod throttle;
pub mod tools;

use serde::Serialize;

/// Options every command shares.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    /// Print one JSON value on stdout instead of text.
    pub json: bool,
}

/// How a command ended. Errors (exit code 2) travel as `anyhow::Error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Exit code 0.
    Good,
    /// Exit code 1: the command worked, and its answer is "no" (a rejected change, a failed check).
    Bad,
}

impl Context {
    /// Prints a command's result: JSON for `--json`, otherwise the given text.
    pub fn print<T: Serialize>(&self, value: &T, text: impl FnOnce(&T) -> String) -> anyhow::Result<()> {
        if self.json {
            println!("{}", serde_json::to_string_pretty(value)?);
        } else {
            println!("{}", text(value).trim_end());
        }
        Ok(())
    }

    /// Progress notes go to stderr, so stdout stays one clean result.
    pub fn note(&self, text: impl AsRef<str>) {
        eprintln!("{}", text.as_ref());
    }
}
