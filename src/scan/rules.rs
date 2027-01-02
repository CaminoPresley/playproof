//! Loads the rules in `rules/`, and runs them over one file at a time.
use super::frames::{ALWAYS, FIXED, FRAME, Frames, Guard, Pace};
use super::language::Lang;
use crate::project::Engine;
use crate::report::{Category, Finding, Severity};
use anyhow::{Context as _, Result};
use ast_grep_config::{GlobalRules, RuleConfig, SerializableRuleConfig};
use ast_grep_core::matcher::{Matcher, MatcherExt};
use ast_grep_core::tree_sitter::LanguageExt;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

/// A rule is an ast-grep rule with these extra facts under `metadata`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extra {
    pub category: Category,
    /// Report only code that runs every frame.
    #[serde(default)]
    pub scope: Option<Scope>,
    /// Code the rule must find, and code it must leave alone. Tests check both.
    #[cfg_attr(not(test), expect(dead_code, reason = "examples are for the tests"))]
    pub bad: Vec<String>,
    #[cfg_attr(not(test), expect(dead_code, reason = "examples are for the tests"))]
    pub good: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// Every single frame or physics step, with no condition at all in front of it.
    Always,
    /// Every frame or physics step, with no condition that makes it rare.
    Frame,
    /// Like `frame`, without fixed physics steps: the time between two runs changes.
    Render,
    /// Fixed physics steps only, behind any condition.
    Fixed,
    /// Every frame or physics step, also behind a condition that is sometimes true.
    Often,
}

impl Scope {
    fn holds(self, pace: Option<(Pace, Guard)>) -> bool {
        let Some((pace, guard)) = pace else { return false };
        match self {
            Self::Always => guard == Guard::None && pace & ALWAYS != 0,
            Self::Frame => guard != Guard::Rare,
            Self::Render => guard != Guard::Rare && pace & FRAME != 0,
            Self::Fixed => pace & !ALWAYS == FIXED,
            Self::Often => true,
        }
    }
}

pub struct Rule {
    pub config: RuleConfig<Lang>,
    pub extra: Extra,
}

/// The rules for one engine, ready to run.
pub struct Rules {
    pub engine: Engine,
    pub list: Vec<Rule>,
    /// For each language, which rules can start at which kind of syntax node.
    by_kind: HashMap<Lang, Vec<Vec<usize>>>,
}

/// Every rule file, and the engine it is for. None: every game in that language.
pub const FILES: &[(Option<Engine>, &str, &str)] = &[
    (Some(Engine::Bevy), "bevy/rules.yml", include_str!("../../rules/bevy/rules.yml")),
    (None, "cpp/rules.yml", include_str!("../../rules/cpp/rules.yml")),
    (None, "csharp/bugs.yml", include_str!("../../rules/csharp/bugs.yml")),
    (None, "csharp/performance.yml", include_str!("../../rules/csharp/performance.yml")),
    (None, "csharp/races.yml", include_str!("../../rules/csharp/races.yml")),
    (Some(Engine::GameMaker), "gamemaker/gml.yml", include_str!("../../rules/gamemaker/gml.yml")),
    (Some(Engine::Godot), "godot/bugs.yml", include_str!("../../rules/godot/bugs.yml")),
    (Some(Engine::Godot), "godot/csharp.yml", include_str!("../../rules/godot/csharp.yml")),
    (Some(Engine::Godot), "godot/performance.yml", include_str!("../../rules/godot/performance.yml")),
    (Some(Engine::Godot), "godot/races.yml", include_str!("../../rules/godot/races.yml")),
    (None, "javascript/rules.yml", include_str!("../../rules/javascript/rules.yml")),
    (Some(Engine::Love), "love/rules.yml", include_str!("../../rules/love/rules.yml")),
    (None, "lua/rules.yml", include_str!("../../rules/lua/rules.yml")),
    (Some(Engine::MonoGame), "monogame/rules.yml", include_str!("../../rules/monogame/rules.yml")),
    (Some(Engine::Roblox), "roblox/bugs.yml", include_str!("../../rules/roblox/bugs.yml")),
    (Some(Engine::Roblox), "roblox/performance.yml", include_str!("../../rules/roblox/performance.yml")),
    (Some(Engine::Roblox), "roblox/races.yml", include_str!("../../rules/roblox/races.yml")),
    (None, "rust/rules.yml", include_str!("../../rules/rust/rules.yml")),
    (Some(Engine::Unity), "unity/bugs.yml", include_str!("../../rules/unity/bugs.yml")),
    (Some(Engine::Unity), "unity/performance.yml", include_str!("../../rules/unity/performance.yml")),
    (Some(Engine::Unity), "unity/races.yml", include_str!("../../rules/unity/races.yml")),
    (Some(Engine::Unreal), "unreal/bugs.yml", include_str!("../../rules/unreal/bugs.yml")),
    (Some(Engine::Unreal), "unreal/performance.yml", include_str!("../../rules/unreal/performance.yml")),
    (Some(Engine::Unreal), "unreal/races.yml", include_str!("../../rules/unreal/races.yml")),
    (Some(Engine::Web), "web/rules.yml", include_str!("../../rules/web/rules.yml")),
];

impl Rules {
    pub fn load(engine: Engine) -> Result<Self> {
        let mut rules = Self { engine, list: vec![], by_kind: HashMap::new() };
        for (only, name, text) in FILES {
            if only.is_some_and(|only| only != engine) || name.ends_with("/gml.yml") {
                continue;
            }
            rules.add(text).with_context(|| format!("rules/{name}"))?;
        }
        Ok(rules)
    }

    fn add(&mut self, text: &str) -> Result<()> {
        for source in ast_grep_config::from_multiple::<SerializableRuleConfig<Lang>>(text)? {
            // TypeScript is JavaScript with types, so each JavaScript rule also reads TypeScript.
            let languages = match source.language {
                Lang::JavaScript => &[Lang::JavaScript, Lang::TypeScript, Lang::Tsx][..],
                _ => &[source.language][..],
            };
            for &language in languages {
                let mut source = source.clone();
                source.language = language;
                let id = source.id.clone();
                let extra = serde_json::to_value(&source.metadata)?;
                let extra = Extra::deserialize(extra).with_context(|| format!("metadata of {id}"))?;
                let config = RuleConfig::try_from(source, &GlobalRules::default()).with_context(|| id.clone())?;
                let kinds = config.matcher.potential_kinds().with_context(|| format!("{id} matches anything"))?;
                let table = self.by_kind.entry(language).or_default();
                for kind in &kinds {
                    if table.len() <= kind {
                        table.resize(kind + 1, vec![]);
                    }
                    table[kind].push(self.list.len());
                }
                self.list.push(Rule { config, extra });
            }
        }
        Ok(())
    }

    /// Finds problems in one file. Also gives the line of the first part that could not be parsed.
    pub fn check(
        &self,
        file: &str,
        lang: Lang,
        text: &str,
        known: &HashMap<String, Pace>,
    ) -> (Vec<Finding>, Option<usize>) {
        let prepared = if self.engine == Engine::Unreal { hide_macros(text) } else { Cow::Borrowed(text) };
        let tree = lang.ast_grep(&prepared);
        let root = tree.root();
        let empty = vec![];
        let table = self.by_kind.get(&lang).unwrap_or(&empty);
        let frames = Frames::find(&root, self.engine, known);
        let (mut findings, mut unread, mut seen) = (vec![], None, HashMap::new());
        for node in root.dfs() {
            let line = node.start_pos().line();
            if node.is_error() && unread.is_none() {
                unread = Some(line + 1);
            }
            for &index in table.get(node.kind_id() as usize).into_iter().flatten() {
                let rule = &self.list[index];
                // One expression can match on several levels, and the outer one comes first.
                let end = node.range().end;
                if seen.get(&index).is_some_and(|last| end <= *last) {
                    continue;
                }
                let Some(found) = rule.config.matcher.match_node(node.clone()) else { continue };
                if rule.extra.scope.is_some_and(|scope| !scope.holds(frames.pace(&node))) {
                    continue;
                }
                seen.insert(index, end);
                findings.push(Finding {
                    rule: rule.config.id.clone(),
                    category: rule.extra.category,
                    severity: severity(&rule.config.severity),
                    message: rule.config.get_message(&found).trim().into(),
                    help: rule.config.note.as_ref().map(|note| note.trim().into()),
                    file: file.into(),
                    line: line + 1,
                    column: node.start_pos().column(&node) + 1,
                    snippet: line_of(text, line),
                    source: "playproof".into(),
                    id: String::new(),
                });
            }
        }
        (findings, unread)
    }
}

pub fn severity(severity: &ast_grep_config::Severity) -> Severity {
    match severity {
        ast_grep_config::Severity::Error => Severity::High,
        ast_grep_config::Severity::Warning => Severity::Medium,
        _ => Severity::Low,
    }
}

/// One line of a file, without its indent, and not too long.
pub fn line_of(text: &str, line: usize) -> String {
    text.lines().nth(line).unwrap_or_default().trim().chars().take(200).collect()
}

/// Unreal's macros are not C++ a parser understands. This turns them into comments of the same length, so
/// `UPROPERTY(EditAnywhere)` reads `/*ROPERTY(EditAnywhe*/` and every position stays right.
pub fn hide_macros(text: &str) -> Cow<'_, str> {
    static MACRO: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"//[^\n]*|/\*(?s:.*?)\*/|\b(?:\w+_API\b|(?:UCLASS|USTRUCT|UENUM|UINTERFACE|UPROPERTY|UFUNCTION|UDELEGATE|UMETA|UPARAM|GENERATED_\w*BODY|(?:DECLARE|DEFINE|IMPLEMENT)_\w+)\s*\()",
        )
        .expect("a fixed pattern")
    });
    let mut bytes = text.as_bytes().to_vec();
    let mut end = 0;
    for found in MACRO.find_iter(text) {
        if found.start() < end || found.as_str().starts_with('/') {
            continue;
        }
        if !found.as_str().ends_with('(') {
            bytes[found.range()].fill(b' ');
            continue;
        }
        let Some(range) = brackets(text.as_bytes(), found.start(), found.end()) else { continue };
        end = range.end;
        for index in range.clone() {
            if !bytes[index].is_ascii() || (bytes[index] == b'/' && bytes[index - 1] == b'*') {
                bytes[index] = b' ';
            }
        }
        bytes[range.start..range.start + 2].copy_from_slice(b"/*");
        bytes[range.end - 2..range.end].copy_from_slice(b"*/");
    }
    String::from_utf8(bytes).map_or(Cow::Borrowed(text), Cow::Owned)
}

/// From `start` to the bracket that closes the one just before `inside`.
fn brackets(bytes: &[u8], start: usize, inside: usize) -> Option<Range<usize>> {
    let (mut depth, mut quoted) = (1, false);
    for (index, byte) in bytes.iter().enumerate().skip(inside) {
        match byte {
            b'"' if bytes[index - 1] != b'\\' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(start..index + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::bevy;
    use std::collections::HashSet;

    #[test]
    fn every_rule_finds_its_bad_code_and_leaves_its_good_code_alone() {
        let (mut wrong, mut names) = (vec![], HashSet::new());
        for (only, name, text) in FILES.iter().filter(|(_, name, _)| !name.ends_with("/gml.yml")) {
            let mut rules = Rules { engine: only.unwrap_or(Engine::Custom), list: vec![], by_kind: HashMap::new() };
            if let Err(error) = rules.add(text) {
                wrong.push(format!("rules/{name}: {error:#}"));
            }
            for rule in &rules.list {
                let (id, lang) = (&rule.config.id, rule.config.language);
                assert!(!rule.extra.bad.is_empty() && !rule.extra.good.is_empty(), "{id} has no examples");
                assert!(rule.config.note.is_some(), "{id} does not say how to fix it");
                assert!(names.insert((id.clone(), lang)), "two rules are named {id}");
                let mut patterns = vec![];
                collect_patterns(&serde_json::to_value(&rule.config.rule).unwrap(), &mut patterns);
                for pattern in patterns {
                    let parsed = ast_grep_core::Pattern::try_new(&pattern, lang);
                    assert!(parsed.is_ok_and(|parsed| !parsed.has_error()), "{id} ({lang:?}): bad pattern {pattern}");
                }
                let finds = |code: &String| {
                    let facts =
                        bevy::Facts::read([("main.rs", code.as_str())].into_iter().filter(|_| lang == Lang::Rust));
                    let (found, unread) = rules.check("main", lang, code, &facts.paces);
                    (found.iter().any(|finding| finding.rule == *id), unread)
                };
                for (code, want) in rule
                    .extra
                    .bad
                    .iter()
                    .map(|code| (code, true))
                    .chain(rule.extra.good.iter().map(|code| (code, false)))
                {
                    let (found, unread) = finds(code);
                    if found != want {
                        let problem = if want { "missed" } else { "false alarm" };
                        wrong.push(format!("{problem}: {id} ({lang:?})\n{code}"));
                    }
                    if let Some(line) = unread {
                        wrong.push(format!("cannot parse line {line}: {id} ({lang:?})\n{code}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
    }

    /// A pattern that does not parse would quietly match too little or too much.
    fn collect_patterns(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    match value.as_str().filter(|_| key == "pattern") {
                        Some(pattern) => found.push(pattern.into()),
                        None => collect_patterns(value, found),
                    }
                }
            }
            serde_json::Value::Array(list) => list.iter().for_each(|value| collect_patterns(value, found)),
            _ => {}
        }
    }

    #[test]
    fn every_rule_file_is_built_in() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("rules");
        let on_disk = ignore::Walk::new(&folder)
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|end| end == "yml"))
            .count();
        assert_eq!(on_disk, FILES.len());
    }

    #[test]
    fn unreal_macros_become_comments_of_the_same_length() {
        let text = "class GAME_API AHero {\n\tGENERATED_BODY()\n\tUPROPERTY(meta=(Tip=\"é )\"))\n\tUFoo* Foo;\n};";
        let hidden = hide_macros(text);
        assert_eq!(hidden.len(), text.len());
        assert!(hidden.contains("/*ROPERTY(") && hidden.contains("*/\n\tUFoo* Foo;") && !hidden.contains("GAME_API"));
    }
}
