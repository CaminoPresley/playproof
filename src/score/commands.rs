//! Runs the game's own build and test commands, and reads how many tests ran.
use crate::tools;
use anyhow::{Context as _, Result};
use regex::Regex;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

/// Used when `[commands] timeout` is not set.
const TIMEOUT: u64 = 1800;

pub struct Ran {
    /// What went wrong, with the useful part of the output. None when it worked.
    pub problem: Option<String>,
    pub output: String,
}

/// Runs one line in the system's shell, in the game's folder.
pub fn shell(line: &str, root: &Path, timeout: Option<u64>) -> Result<Ran> {
    let seconds = timeout.unwrap_or(TIMEOUT);
    let mut command = command(line);
    command.current_dir(root);
    crate::throttle::as_real_user(&mut command)?;
    let output =
        tools::capture(&mut command, Duration::from_secs(seconds)).with_context(|| format!("cannot run `{line}`"))?;
    let text = COLOUR.replace_all(&format!("{}\n{}", output.stdout, output.stderr), "").into_owned();
    let problem = match output.status {
        Some(status) if status.success() => None,
        Some(_) => Some(format!("`{line}` failed:\n{}", useful(&text))),
        None => Some(format!("`{line}` did not finish in {seconds} seconds:\n{}", useful(&text))),
    };
    Ok(Ran { problem, output: text })
}

#[cfg(windows)]
fn command(line: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new("cmd");
    // cmd reads the rest of its command line itself, so Rust's quoting would break quotes in `line`.
    command.raw_arg(format!("/D /S /C \"{line}\""));
    command
}

#[cfg(not(windows))]
fn command(line: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", line]);
    command
}

static COLOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new("\x1b\\[[0-9;?]*[A-Za-z]").unwrap());

/// The lines an agent needs: those that mention an error, else the last ones.
fn useful(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect();
    let errors: Vec<&str> =
        lines.iter().filter(|line| line.to_lowercase().contains("error")).take(8).copied().collect();
    let chosen = if errors.is_empty() { lines[lines.len().saturating_sub(12)..].to_vec() } else { errors };
    chosen.iter().map(|line| format!("  {}", line.chars().take(300).collect::<String>())).collect::<Vec<_>>().join("\n")
}

/// How many tests passed, from the summary of a known test runner. None: the output is not one we can read.
pub fn passed_tests(output: &str) -> Option<usize> {
    // The first runner that matches wins: later patterns also match parts of earlier ones.
    static RUNNERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"test result: \w+\. (\d+) passed",                  // cargo test
            r"(?m)^\s*Tests:?\s.*?(\d+) passed",                 // jest, vitest
            r"(?m)^(?:#|ℹ) pass (\d+)",                          // node --test, TAP
            r"(\d+) passing\b",                                  // mocha
            r"\[  PASSED  \] (\d+) tests?",                      // GoogleTest
            r"All tests passed \(\d+ assertions? in (\d+) test", // Catch2
            r"test cases:\s*\d+\s*\|\s*(\d+) passed",            // doctest, Catch2
            r"Passed!\s+-[^\n]*?Passed:\s*(\d+)",                // dotnet test, one line
            r"(?m)^\s*Passed:\s*(\d+)",                          // dotnet test, long form
            r"(?m)^\s*Passing(?: Tests)?:?\s+(\d+)",             // GUT (Godot)
            r"(\d+) test cases",                                 // gdUnit4 (Godot)
            r"(\d+) success(?:es)?\b",                           // busted (Lua)
            r"(\d+) passed",                                     // pytest
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).unwrap())
        .collect()
    });
    static PYTHON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Ran (\d+) tests?").unwrap());
    static SKIPPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"skipped=(\d+)").unwrap());
    static CTEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) tests? failed out of (\d+)").unwrap());

    let sum = |pattern: &Regex, group: usize| {
        let numbers: Vec<usize> = pattern.captures_iter(output).filter_map(|found| found[group].parse().ok()).collect();
        (!numbers.is_empty()).then(|| numbers.iter().sum::<usize>())
    };
    if let Some(total) = sum(&CTEST, 2) {
        return Some(total.saturating_sub(sum(&CTEST, 1).unwrap_or(0)));
    }
    if let Some(total) = sum(&PYTHON, 1) {
        return Some(total.saturating_sub(sum(&SKIPPED, 1).unwrap_or(0)));
    }
    let verbose_go = output.matches("--- PASS:").count();
    RUNNERS.iter().find_map(|pattern| sum(pattern, 1)).or((verbose_go > 0).then_some(verbose_go))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_summaries_of_common_test_runners() {
        for (output, count) in [
            ("test result: ok. 3 passed; 0 failed\ntest result: ok. 4 passed; 0 failed", Some(7)),
            ("===== 5 passed, 1 skipped in 0.1s =====", Some(5)),
            ("Ran 6 tests in 0.001s\n\nOK (skipped=2)", Some(4)),
            ("Test Suites: 1 passed, 1 total\nTests:       1 skipped, 8 passed, 9 total", Some(8)),
            (" Test Files  1 passed (1)\n      Tests  3 passed (3)", Some(3)),
            ("# tests 4\n# pass 3\n# skipped 1", Some(3)),
            ("100% tests passed, 0 tests failed out of 12", Some(12)),
            ("Passed!  - Failed:     0, Passed:     9, Skipped:     1, Total:    10", Some(9)),
            ("[==========] 2 tests ran.\n[  PASSED  ] 2 tests.", Some(2)),
            ("all good", None),
        ] {
            assert_eq!(passed_tests(output), count, "{output}");
        }
    }

    #[test]
    fn a_failed_command_shows_its_error_lines() {
        let folder = tempfile::tempdir().unwrap();
        let ran = shell("echo fine && echo error: no such thing && exit 3", folder.path(), None).unwrap();
        let problem = ran.problem.unwrap();
        assert!(problem.contains("error: no such thing") && !problem.contains("  fine"), "{problem}");
        assert!(shell("echo \"two words\"", folder.path(), None).unwrap().output.contains("two words"));
    }
}
