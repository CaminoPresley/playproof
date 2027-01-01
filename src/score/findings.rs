//! Turns findings into points, and keeps counting the ones that were only hidden.
use crate::config::Config;
use crate::project::Project;
use crate::report::{Category, Finding, Severity, fingerprint};
use crate::scan::{self, Options};
use anyhow::{Context as _, Result};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

type Scan = fn(&Project, &Config, &Options) -> Result<scan::Report>;

pub fn points(severity: Severity) -> f64 {
    match severity {
        Severity::Low => 1.0,
        Severity::Medium => 3.0,
        Severity::High => 10.0,
    }
}

pub fn total<'a>(findings: impl IntoIterator<Item = &'a Finding>, category: Category) -> f64 {
    findings.into_iter().filter(|finding| finding.category == category).map(|finding| points(finding.severity)).sum()
}

/// Comments and attributes that tell some scanner to look away. Group 1 is the word that does it.
static LOOK_AWAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        (ast-grep-ignore|playproof-ignore|nosemgrep|NOLINT|NOSONAR|noqa|cppcheck-suppress|biome-ignore
        |(?:eslint|oxlint|gdlint|pylint|stylelint|resharper|ReSharper):?\s*(?:-?disable|ignore)
        |@ts-(?:ignore|nocheck|expect-error)|type:\s*ignore|pyright:\s*ignore|mypy:\s*ignore|fmt:\s*off
        |luacheck:\s*(?:ignore|push|no)|selene:\s*allow|gdlint:\s*ignore|@?warning_ignore(?:_start)?
        |SuppressMessage|@SuppressWarnings|@Suppress\b|codeql\s*\[|lgtm\s*\[|\bnosec\b
        |\#\s*pragma\s+warning\s*(?:disable|\(\s*(?:disable|suppress))|\#\s*pragma\s+(?:GCC|clang)\s+diagnostic\s+ignored)
        |\#!?\[\s*(?:cfg_attr\s*\([^\]]*?)?(allow|expect)\s*\(",
    )
    .unwrap()
});

/// Code files that hold suppression comments: path from the game's folder, text, and how many.
fn silenced_files(root: &Path) -> Vec<(String, String, usize)> {
    let walk = ignore::WalkBuilder::new(root).require_git(false).build().flatten();
    walk.filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter(|entry| entry.metadata().is_ok_and(|data| data.len() < 2_000_000))
        .filter(|entry| is_code(&entry.path().to_string_lossy()))
        .filter_map(|entry| {
            let text = String::from_utf8_lossy(&std::fs::read(entry.path()).ok()?).into_owned();
            let count = LOOK_AWAY.find_iter(&text).count();
            let path = entry.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
            (count > 0).then_some((path, text, count))
        })
        .collect()
}

pub fn is_code(path: &str) -> bool {
    super::features::language(path).is_some() || path.ends_with(".gd") || path.ends_with(".gdshader")
}

/// Breaks the words that silence a scanner, without moving any line. `allow(..)` becomes `warn(..)`, so Rust still builds.
fn unsilence(text: &str) -> String {
    LOOK_AWAY
        .replace_all(text, |found: &regex::Captures| match found.get(2) {
            Some(word) => {
                found[0].replacen(&format!("{}(", word.as_str()), "warn(", 1).replacen(word.as_str(), "warn", 1)
            }
            None => found[0].chars().map(|c| if c.is_alphanumeric() || c == '@' { 'x' } else { c }).collect(),
        })
        .into_owned()
}

pub struct Silenced {
    /// Suppression comments in the whole game.
    pub comments: usize,
    pub files: HashSet<String>,
    /// Findings that only those comments keep out of a scan.
    pub findings: Vec<Finding>,
}

/// Scans copies of the files with suppression comments, once as they are and once with the comments broken.
/// What only the second scan reports is a hidden finding. The game's own files are not touched.
pub fn silenced(project: &Project, config: &Config, options: &Options, scan: Scan) -> Result<Silenced> {
    let files = silenced_files(&project.root);
    let comments = files.iter().map(|(_, _, count)| count).sum();
    let names = files.iter().map(|(path, ..)| path.clone()).collect();
    if files.is_empty() {
        return Ok(Silenced { comments, files: names, findings: vec![] });
    }
    let scan_copy = |edit: fn(&str) -> String| -> Result<Vec<Finding>> {
        let folder = tempfile::tempdir().context("cannot make a temporary folder")?;
        for (path, text, _) in &files {
            let target = folder.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap_or(folder.path()))?;
            std::fs::write(target, edit(text))?;
        }
        let copy = Project { root: folder.path().to_path_buf(), ..project.clone() };
        Ok(scan(&copy, config, options)?.findings)
    };
    let place = |finding: &Finding| (finding.rule.clone(), finding.file.clone(), finding.line, finding.source.clone());
    let mut seen: HashMap<_, usize> = HashMap::new();
    for finding in scan_copy(str::to_owned)? {
        *seen.entry(place(&finding)).or_default() += 1;
    }
    let mut hidden = scan_copy(unsilence)?;
    hidden.retain(|finding| match seen.get_mut(&place(finding)) {
        Some(count) if *count > 0 => {
            *count -= 1;
            false
        }
        _ => true,
    });
    Ok(Silenced { comments, files: names, findings: hidden })
}

/// The findings of `before` that are gone from `after`, and the new ones. Moving or reformatting code is neither.
pub fn difference<'a>(before: &'a [Finding], after: &'a [Finding]) -> (Vec<&'a Finding>, Vec<&'a Finding>) {
    let (mut gone, mut new): (Vec<_>, Vec<_>) = (only_in(before, after), only_in(after, before));
    gone.retain(|old| {
        let same = new
            .iter()
            .position(|finding| (&finding.rule, &finding.file, &finding.source) == (&old.rule, &old.file, &old.source));
        same.map(|index| new.remove(index)).is_none()
    });
    (gone, new)
}

fn only_in<'a>(these: &'a [Finding], others: &[Finding]) -> Vec<&'a Finding> {
    let ids: HashSet<&str> = others.iter().map(|finding| finding.id.as_str()).collect();
    these.iter().filter(|finding| !ids.contains(finding.id.as_str())).collect()
}

/// Adds findings to a report and gives all of them fresh ids.
pub fn add(findings: &mut Vec<Finding>, more: Vec<Finding>) {
    findings.extend(more);
    fingerprint(findings);
}

pub fn place(finding: &Finding) -> String {
    match finding.line {
        0 => finding.file.clone(),
        line => format!("{}:{line}", finding.file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_every_kind_of_suppression_without_moving_lines() {
        for line in [
            "// ast-grep-ignore",
            "# ast-grep-ignore: some-rule",
            "foo(); // NOLINT(bugprone-x)",
            "// NOLINTNEXTLINE",
            "import os  # noqa: F401",
            "#pragma warning disable CS0168",
            "#pragma warning(disable : 4996)",
            "#pragma clang diagnostic ignored \"-Wall\"",
            "#[allow(dead_code)]",
            "#![expect(clippy::all)]",
            "// eslint-disable-next-line no-loop",
            "// @ts-ignore",
            "x = y  # type: ignore",
            "@warning_ignore(\"unused\")",
            "-- luacheck: ignore",
            "# pylint: disable=all",
            "// ReSharper disable once All",
        ] {
            let text = format!("a\n{line}\nb");
            assert_eq!(LOOK_AWAY.find_iter(&text).count(), 1, "{line}");
            let broken = unsilence(&text);
            assert_eq!(LOOK_AWAY.find_iter(&broken).count(), 0, "{broken}");
            assert_eq!(broken.lines().count(), 3);
        }
        assert_eq!(unsilence("#[allow(dead_code)]"), "#[warn(dead_code)]");
        assert_eq!(unsilence("let allow = expect(1);"), "let allow = expect(1);");
    }
}
