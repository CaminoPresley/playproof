//! Plain-text rules for GameMaker Language, which has no parser we can use. They only cover what text can show for sure.
use super::rules::{line_of, severity};
use crate::report::{Category, Finding};
use anyhow::{Context as _, Result};
use regex::Regex;
use serde::Deserialize;

const RULES: &str = include_str!("../../rules/gamemaker/gml.yml");

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Rule {
    id: String,
    severity: ast_grep_config::Severity,
    category: Category,
    message: String,
    note: String,
    /// Which files it reads.
    files: String,
    regex: String,
    /// Report only code that no `if`, loop or early `exit` can skip.
    #[serde(default)]
    always_runs: bool,
    /// Quiet when this is in the same file.
    unless: Option<String>,
    /// Quiet when this is anywhere in the game. `$1` is the first group of `regex`.
    unless_in_project: Option<String>,
    #[cfg_attr(not(test), expect(dead_code, reason = "examples are for the tests"))]
    example_file: String,
    #[cfg_attr(not(test), expect(dead_code, reason = "examples are for the tests"))]
    bad: Vec<String>,
    #[cfg_attr(not(test), expect(dead_code, reason = "examples are for the tests"))]
    good: Vec<String>,
}

fn rules() -> Result<Vec<Rule>> {
    ast_grep_config::from_multiple(RULES).context("rules/gamemaker/gml.yml")
}

pub fn count() -> usize {
    rules().map_or(0, |rules| rules.len())
}

/// Reads all GML files of a game, given as path and text.
pub fn check(files: &[(String, String)]) -> Result<Vec<Finding>> {
    let hidden: Vec<String> = files.iter().map(|(_, text)| hide(text, true)).collect();
    let mut findings = vec![];
    for rule in rules()? {
        let pattern = Regex::new(&rule.regex).with_context(|| rule.id.clone())?;
        let names = Regex::new(&rule.files)?;
        let unless = rule.unless.as_deref().map(Regex::new).transpose()?;
        for ((file, text), code) in files.iter().zip(&hidden) {
            if !names.is_match(file) || unless.as_ref().is_some_and(|unless| unless.is_match(&hide(text, false))) {
                continue;
            }
            for found in pattern.captures_iter(code) {
                let whole = found.get(0).expect("group 0 always matches");
                if rule.always_runs && !always_runs(&code[..whole.start()]) {
                    continue;
                }
                if let Some(unless) = &rule.unless_in_project {
                    let mut wanted = String::new();
                    found.expand(&unless.replace("$1", "${1}").replace("$2", "${2}"), &mut wanted);
                    let wanted = Regex::new(&wanted)?;
                    if hidden.iter().any(|code| wanted.is_match(code)) {
                        continue;
                    }
                }
                // A rule can name the part to point at `here`.
                let whole = found.name("here").unwrap_or(whole);
                let start = whole.start() + whole.as_str().len() - whole.as_str().trim_start().len();
                let line = text[..start].matches('\n').count();
                let column = text[..start].rsplit('\n').next().unwrap_or_default().chars().count() + 1;
                findings.push(Finding {
                    rule: rule.id.clone(),
                    category: rule.category,
                    severity: severity(&rule.severity),
                    message: rule.message.clone(),
                    help: Some(rule.note.clone()),
                    file: file.clone(),
                    line: line + 1,
                    column,
                    snippet: line_of(text, line),
                    source: "playproof".into(),
                    id: String::new(),
                });
                // What is missing is missing for the whole file, so one finding says it all.
                if unless.is_some() {
                    break;
                }
            }
        }
    }
    Ok(findings)
}

/// Whether code after `before` runs each time: outside all braces, with no condition or `exit` in front.
fn always_runs(before: &str) -> bool {
    let depth = before.matches('{').count() as isize - before.matches('}').count() as isize;
    let statement = before.rsplit([';', '{', '}']).next().unwrap_or_default();
    let word = |text: &str, words: &[&str]| {
        text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|part| words.contains(&part))
    };
    depth == 0
        && !word(statement, &["if", "else", "for", "while", "repeat", "with", "case", "function"])
        && !word(before, &["exit", "return"])
}

/// Blanks comments, and the inside of `strings` too. Every position stays.
fn hide(text: &str, strings: bool) -> String {
    static HIDDEN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?s)//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*""#).expect("a fixed pattern")
    });
    let blank = |found: &regex::Captures| {
        if !strings && found[0].starts_with('"') {
            return found[0].to_string();
        }
        found[0]
            .bytes()
            .map(|byte| {
                if byte == b'\n' {
                    '\n'
                } else if byte == b'"' {
                    '"'
                } else {
                    ' '
                }
            })
            .collect::<String>()
    };
    HIDDEN.replace_all(text, blank).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_rule_finds_its_bad_code_and_leaves_its_good_code_alone() {
        for rule in rules().unwrap() {
            assert!(!rule.bad.is_empty() && !rule.good.is_empty(), "{} has no examples", rule.id);
            let finds = |code: &String| {
                let found = check(&[(rule.example_file.clone(), code.clone())]).unwrap();
                found.iter().any(|finding| finding.rule == rule.id)
            };
            rule.bad.iter().for_each(|code| assert!(finds(code), "missed: {}\n{code}", rule.id));
            rule.good.iter().for_each(|code| assert!(!finds(code), "false alarm: {}\n{code}", rule.id));
        }
    }

    #[test]
    fn a_comment_does_not_count_as_a_check() {
        for rule in rules().unwrap().iter().filter(|rule| rule.unless.is_some()) {
            let code = format!("{}\n// {}", rule.bad[0], rule.good.join(" ").replace('\n', " "));
            let found = check(&[(rule.example_file.clone(), code)]).unwrap();
            assert!(found.iter().any(|finding| finding.rule == rule.id), "{}", rule.id);
        }
    }

    #[test]
    fn positions_survive_text_that_is_not_english() {
        let code = "// é ü\nx = \"é\"; near = ds_list_create();".to_string();
        let found = check(&[("objects/oHero/Step_0.gml".into(), code)]).unwrap();
        assert_eq!((found[0].line, found[0].column), (2, 17));
    }
}
