//! SARIF 2.1.0, the format most scanners and GitHub share: reading the findings of other tools, and writing ours.
use super::Report;
use crate::project::Project;
use crate::report::{Category, Finding, Severity};
use crate::tools;
use anyhow::{Context as _, Result};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

/// Reads the findings in a SARIF file. `tool` is used when the file does not name its scanner.
pub fn read(text: &str, tool: &str, project: &Project) -> Result<Vec<Finding>> {
    let sarif: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .context("this is not a SARIF file: it is not JSON")?;
    let runs = sarif["runs"].as_array().context("this is not a SARIF file: it has no runs")?;
    let mut findings = vec![];
    for run in runs {
        let driver = &run["tool"]["driver"];
        let source = driver["name"].as_str().unwrap_or(tool).to_lowercase();
        let empty = vec![];
        let rules = driver["rules"].as_array().unwrap_or(&empty);
        for result in run["results"].as_array().unwrap_or(&empty) {
            let suppressed = result["suppressions"].as_array().is_some_and(|list| !list.is_empty());
            if suppressed || matches!(result["kind"].as_str(), Some("pass" | "notApplicable")) {
                continue;
            }
            let named = result["ruleId"].as_str().or_else(|| result["rule"]["id"].as_str());
            let index = result["ruleIndex"].as_u64().or_else(|| result["rule"]["index"].as_u64());
            let rule = match index.and_then(|index| rules.get(index as usize)) {
                Some(rule) => rule,
                None => rules.iter().find(|rule| rule["id"].as_str() == named).unwrap_or(&Value::Null),
            };
            let name = named.or_else(|| rule["id"].as_str()).unwrap_or("unnamed");
            let place = &result["locations"][0]["physicalLocation"];
            let region = &place["region"];
            let message = message(result, rule);
            let level = result["level"].as_str().or_else(|| rule["defaultConfiguration"]["level"].as_str());
            findings.push(Finding {
                rule: name.into(),
                category: category(result, rule, name, &message),
                severity: match level {
                    Some("error") => Severity::High,
                    Some("note" | "none") => Severity::Low,
                    _ => Severity::Medium,
                },
                help: rule["help"]["text"].as_str().filter(|help| *help != message).map(one_line),
                message,
                file: path(place["artifactLocation"]["uri"].as_str().unwrap_or_default(), project),
                line: region["startLine"].as_u64().unwrap_or(0) as usize,
                column: region["startColumn"].as_u64().unwrap_or(0) as usize,
                snippet: region["snippet"]["text"].as_str().map(one_line).unwrap_or_default(),
                source: source.clone(),
                id: String::new(),
            });
        }
    }
    Ok(findings)
}

/// A result can hold its message, or name one of its rule's messages and fill in `{0}`.
fn message(result: &Value, rule: &Value) -> String {
    let message = &result["message"];
    let named = || rule["messageStrings"][message["id"].as_str()?]["text"].as_str();
    let text = message["text"].as_str().or_else(named).or_else(|| rule["shortDescription"]["text"].as_str());
    let mut text = text.unwrap_or_default().to_string();
    for (index, argument) in message["arguments"].as_array().into_iter().flatten().enumerate() {
        text = text.replace(&format!("{{{index}}}"), argument.as_str().unwrap_or_default());
    }
    one_line(&text)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect()
}

fn category(result: &Value, rule: &Value, name: &str, message: &str) -> Category {
    // Our own files say it, so nothing is lost when one is read back.
    if let Ok(category) = serde_json::from_value(result["properties"]["category"].clone()) {
        return category;
    }
    let tags = rule["properties"]["tags"].as_array().into_iter().flatten().filter_map(Value::as_str);
    guess(&format!("{name} {} {message}", tags.collect::<Vec<_>>().join(" ")))
}

/// Other tools do not sort findings like we do, so this looks at the words they use.
pub fn guess(text: &str) -> Category {
    static RACE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\brace\b|race-condition|data.?race|thread|concurren|deadlock|\b(un)?await|async\b|mutex|atomic",
        )
        .expect("a fixed pattern")
    });
    static SLOW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)performance|\bperf\b|\bslow|inefficien|unnecessary (copy|allocation|clone)")
            .expect("a fixed pattern")
    });
    match () {
        () if RACE.is_match(text) => Category::Race,
        () if SLOW.is_match(text) => Category::Performance,
        () => Category::Bug,
    }
}

/// Turns `file:///C:/game/src/a.cs`, an absolute path or a relative one into a path from the project folder.
fn path(uri: &str, project: &Project) -> String {
    let uri = decode(uri);
    let plain = tools::slashes(Path::new(uri.strip_prefix("file://").unwrap_or(&uri)));
    // `/C:/game` is how a Windows path looks in a URI.
    let plain = match plain.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &plain[1..],
        _ => &plain,
    };
    let root = tools::slashes(&project.root);
    let same = plain
        .get(..root.len())
        .is_some_and(|start| if cfg!(windows) { start.eq_ignore_ascii_case(&root) } else { start == root });
    let inside = if same { plain[root.len()..].trim_start_matches('/') } else { plain };
    inside.trim_start_matches("./").into()
}

fn decode(uri: &str) -> String {
    let (bytes, mut out, mut at) = (uri.as_bytes(), vec![], 0);
    while at < bytes.len() {
        let code = (bytes[at] == b'%').then(|| uri.get(at + 1..at + 3)).flatten();
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Encodes a path for a URI. Slashes stay.
fn encode(path: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte);
    path.bytes().map(|byte| if plain(byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

/// Writes one run for each scanner, so GitHub shows who found what.
pub fn write(report: &Report) -> Value {
    let mut sources: BTreeMap<&str, Vec<&Finding>> = BTreeMap::from([("playproof", vec![])]);
    for finding in &report.findings {
        sources.entry(&finding.source).or_default().push(finding);
    }
    let skipped: Vec<_> = report
        .skipped
        .iter()
        .map(|skipped| {
            json!({ "level": "warning", "message": { "text": format!("Not checked: {}: {}", skipped.what, skipped.why) } })
        })
        .collect();
    let runs = sources.into_iter().map(|(source, findings)| {
        let rules: BTreeMap<&str, &Finding> =
            findings.iter().map(|finding| (finding.rule.as_str(), *finding)).collect();
        let rules: Vec<_> = rules
            .iter()
            .map(|(id, finding)| {
                json!({
                    "id": id,
                    "shortDescription": { "text": finding.message },
                    "help": { "text": finding.help.as_deref().unwrap_or(&finding.message) },
                    "properties": { "tags": [finding.category] },
                })
            })
            .collect();
        let mut driver = json!({ "name": source, "rules": rules });
        let mut invocation = json!({ "executionSuccessful": true });
        if source == "playproof" {
            driver["version"] = env!("CARGO_PKG_VERSION").into();
            driver["informationUri"] = env!("CARGO_PKG_REPOSITORY").into();
            invocation["toolExecutionNotifications"] = skipped.clone().into();
        }
        json!({
            "tool": { "driver": driver },
            "automationDetails": { "id": format!("playproof/{source}/") },
            "columnKind": "unicodeCodePoints",
            "invocations": [invocation],
            "results": findings.iter().map(|finding| result(finding)).collect::<Vec<_>>(),
        })
    });
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": runs.collect::<Vec<_>>(),
    })
}

fn result(finding: &Finding) -> Value {
    let mut place = json!({ "artifactLocation": { "uri": encode(&finding.file) } });
    if finding.line > 0 {
        place["region"] = json!({
            "startLine": finding.line,
            "startColumn": finding.column.max(1),
            "snippet": { "text": finding.snippet },
        });
    }
    json!({
        "ruleId": finding.rule,
        "level": match finding.severity {
            Severity::High => "error",
            Severity::Medium => "warning",
            Severity::Low => "note",
        },
        "message": { "text": finding.message },
        "locations": [{ "physicalLocation": place }],
        "partialFingerprints": { "playproof/v1": finding.id },
        "properties": { "category": finding.category },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Engine;

    fn project() -> Project {
        let root = if cfg!(windows) { "C:/my game" } else { "/my game" };
        Project { root: root.into(), engine: Engine::Custom, engine_version: None }
    }

    #[test]
    fn reads_the_shapes_other_tools_write() {
        let root = project().root.to_string_lossy().replace(' ', "%20");
        let text = json!({ "runs": [{
            "tool": { "driver": { "name": "ToolX", "rules": [
                { "id": "T1", "defaultConfiguration": { "level": "error" }, "properties": { "tags": ["concurrency"] },
                  "messageStrings": { "default": { "text": "Lock {0}" } } },
            ] } },
            "results": [
                { "ruleIndex": 0, "message": { "id": "default", "arguments": ["it"] }, "locations": [{ "physicalLocation": {
                    "artifactLocation": { "uri": format!("file:///{}/src/a%20b.cs", root.trim_start_matches('/')) },
                    "region": { "startLine": 4, "startColumn": 2 } } }] },
                { "ruleId": "T2", "level": "note", "message": { "text": "slow\n  loop" } },
                { "ruleId": "T3", "message": { "text": "hidden" }, "suppressions": [{ "kind": "inSource" }] },
            ],
        }] });
        let found = read(&text.to_string(), "file", &project()).unwrap();
        assert_eq!(found.len(), 2);
        let first = &found[0];
        assert_eq!((first.file.as_str(), first.line, first.column), ("src/a b.cs", 4, 2));
        assert_eq!((first.rule.as_str(), first.message.as_str(), first.source.as_str()), ("T1", "Lock it", "toolx"));
        assert_eq!((first.category, first.severity), (Category::Race, Severity::High));
        assert_eq!((found[1].category, found[1].severity), (Category::Performance, Severity::Low));
        assert_eq!(found[1].message, "slow loop");
    }

    #[test]
    fn says_what_is_wrong_with_a_file_that_is_not_sarif() {
        assert!(read("nope", "x", &project()).is_err());
        assert!(read("{}", "x", &project()).is_err());
    }

    #[test]
    fn our_own_file_reads_back_the_same() {
        let finding = Finding {
            rule: "r".into(),
            category: Category::Performance,
            severity: Severity::High,
            message: "Loads each frame.".into(),
            help: Some("Load once.".into()),
            file: "src/a b#.cs".into(),
            line: 3,
            column: 5,
            snippet: "Load();".into(),
            source: "playproof".into(),
            id: String::new(),
        };
        let report = Report { project: project(), findings: vec![finding.clone()], files: 1, skipped: vec![] };
        assert_eq!(read(&write(&report).to_string(), "x", &project()).unwrap(), [finding]);
    }
}
