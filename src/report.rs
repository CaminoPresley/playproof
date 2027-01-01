//! What a scan finds. Every scanner, helper tool and extension reports in this one shape.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    /// Two things happening in an order nobody planned: threads, async work, events, network messages.
    Race,
    /// Wrong behaviour: crashes, leaks, soft locks, duplication.
    Bug,
    /// Slow or wasteful code.
    Performance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable rule name, such as `unity-find-in-update`.
    pub rule: String,
    pub category: Category,
    pub severity: Severity,
    /// What is wrong, in one sentence.
    pub message: String,
    /// How to fix it, in one sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Path from the project folder, with forward slashes.
    pub file: String,
    /// Starts at 1. 0 means the whole file.
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub column: usize,
    #[serde(default)]
    pub snippet: String,
    /// Who reported it: `playproof`, a helper tool, or `ext:<name>`.
    #[serde(default)]
    pub source: String,
    /// Stays the same when code above the finding moves it to another line. Filled in by `fingerprint`.
    #[serde(default)]
    pub id: String,
}

/// Sorts findings (worst first), and gives each a stable id.
pub fn fingerprint(findings: &mut [Finding]) {
    findings.sort_by(|a, b| {
        (&a.file, a.line, a.column, &a.rule, &a.source).cmp(&(&b.file, b.line, b.column, &b.rule, &b.source))
    });
    let mut seen: HashMap<String, usize> = HashMap::new();
    for finding in findings.iter_mut() {
        let code = finding.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        let key = [&finding.source, &finding.rule, &finding.file, &code].map(String::as_str).join("\0");
        let copy = seen.entry(key.clone()).or_default();
        let hash = Sha256::digest(format!("{key}\0{copy}"));
        *copy += 1;
        finding.id = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    }
    findings.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.category.cmp(&b.category)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(line: usize, snippet: &str) -> Finding {
        Finding {
            rule: "r".into(),
            category: Category::Bug,
            severity: Severity::Low,
            message: String::new(),
            help: None,
            file: "a.cs".into(),
            line,
            column: 1,
            snippet: snippet.into(),
            source: "playproof".into(),
            id: String::new(),
        }
    }

    #[test]
    fn ids_survive_moved_code_and_tell_copies_apart() {
        let mut before = vec![finding(3, "Find( x )"), finding(9, "Find( x )")];
        let mut after = vec![finding(13, "Find(  x )"), finding(19, "Find( x )")];
        fingerprint(&mut before);
        fingerprint(&mut after);
        assert_ne!(before[0].id, before[1].id);
        assert_eq!(before[0].id, after[0].id);
        assert_eq!(before[1].id, after[1].id);
    }
}
