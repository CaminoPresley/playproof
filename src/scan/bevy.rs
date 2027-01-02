//! Bevy starts systems from `add_systems` calls that can be far from the systems themselves. This reads both over all
//! files, to know which systems run every frame, and which change the same data in an order nobody set.
use super::frames::{FIXED, FRAME, Node, Pace, callee, is_call};
use super::language::Lang;
use super::rules::line_of;
use crate::report::{Category, Finding, Severity};
use ast_grep_core::tree_sitter::LanguageExt;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub struct Facts {
    /// Functions that run every frame, with no condition that makes them rare.
    pub paces: HashMap<String, Pace>,
    systems: HashMap<String, Vec<System>>,
    entries: Vec<Entry>,
    /// "a runs before b", per schedule.
    edges: HashMap<String, Vec<(String, String)>>,
}

struct System {
    file: String,
    line: usize,
    column: usize,
    snippet: String,
    /// Fields of shared resources it changes, and whether it replaces the old value.
    writes: BTreeMap<String, bool>,
}

/// One system or set inside `add_systems` or `configure_sets`.
#[derive(Clone, Default)]
struct Entry {
    schedule: String,
    name: String,
    states: Vec<String>,
    /// It runs only under a condition other than a game state.
    rare: bool,
    /// The author says the order does not matter, or we cannot tell what it is.
    skip: bool,
}

impl Facts {
    pub fn read<'a>(files: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let mut facts = Self::default();
        for (file, text) in files {
            let tree = Lang::Rust.ast_grep(text);
            for node in tree.root().dfs() {
                let kind = node.kind();
                if kind == "function_item" {
                    facts.add_system(file, text, &node);
                } else if is_call(&kind, Lang::Rust) {
                    facts.add_schedule(&node);
                }
            }
        }
        for entry in facts.entries.iter().filter(|entry| !entry.rare) {
            let pace = match entry.schedule.as_str() {
                "First" | "PreUpdate" | "Update" | "PostUpdate" | "Last" | "EguiPrimaryContextPass" => FRAME,
                name if name.starts_with("Fixed") => FIXED,
                _ => continue,
            };
            *facts.paces.entry(entry.name.clone()).or_default() |= pace;
        }
        facts
    }

    fn add_system(&mut self, file: &str, text: &str, node: &Node) {
        let Some(name) = node.field("name") else { return };
        let (Some(parameters), Some(body)) = (node.field("parameters"), node.field("body")) else { return };
        let (mut writes, body) = (BTreeMap::new(), body.text());
        for parameter in parameters.named_children() {
            let (Some(pattern), Some(kind)) = (parameter.field("pattern"), parameter.field("type")) else { continue };
            let (pattern, kind) = (pattern.text(), kind.text());
            let Some(resource) = kind.strip_prefix("ResMut<").and_then(|rest| rest.strip_suffix('>')) else { continue };
            // Order rarely matters for these: each system adds its own items.
            let shared = ["Assets", "NextState", "Messages", "Events", "ButtonInput", "Rng", "Random", "Time"];
            if shared.iter().any(|name| resource.contains(name)) {
                continue;
            }
            let variable = regex::escape(pattern.trim_start_matches("mut "));
            let changes = Regex::new(&format!(r"(?:\b{variable}\.(\w+)|\*{variable})\s*([-+*/%|&^]?)=[^=]"));
            for change in changes.expect("a name is a valid pattern").captures_iter(&body) {
                let field = change.get(1).map(|field| format!(".{}", field.as_str())).unwrap_or_default();
                *writes.entry(format!("{resource}{field}")).or_insert(false) |= change[2].is_empty();
            }
        }
        let start = name.start_pos();
        let system = System {
            file: file.into(),
            line: start.line() + 1,
            column: start.column(&name) + 1,
            snippet: line_of(text, start.line()),
            writes,
        };
        self.systems.entry(name.text().into_owned()).or_default().push(system);
    }

    fn add_schedule(&mut self, call: &Node) {
        let Some(name) = callee(call).and_then(|callee| callee.field("field")) else { return };
        let sets = match name.text().as_ref() {
            "add_systems" => false,
            "configure_sets" => true,
            _ => return,
        };
        let Some(arguments) = call.field("arguments") else { return };
        let arguments: Vec<_> = arguments.named_children().filter(|node| !node.kind().contains("comment")).collect();
        let [schedule, systems] = &arguments[..] else { return };
        let schedule = schedule.text().into_owned();
        let entries = self.read_group(systems, &schedule);
        if !sets {
            self.entries.extend(entries);
        }
    }

    fn order(&mut self, schedule: &str, first: &str, then: &str) {
        self.edges.entry(schedule.into()).or_default().push((format!("{first}>"), format!("{then}<")));
    }

    /// Reads `(a, b.after(a)).chain().run_if(..)`.
    fn read_group(&mut self, node: &Node, schedule: &str) -> Vec<Entry> {
        match node.kind().as_ref() {
            "identifier" | "scoped_identifier" | "generic_function" => {
                vec![Entry { schedule: schedule.into(), name: short(&node.text()), ..Entry::default() }]
            }
            "tuple_expression" | "parenthesized_expression" => {
                node.named_children().flat_map(|child| self.read_group(&child, schedule)).collect()
            }
            "call_expression" => self.read_call(node, schedule),
            _ => vec![],
        }
    }

    fn read_call(&mut self, node: &Node, schedule: &str) -> Vec<Entry> {
        let Some(callee) = callee(node) else { return vec![] };
        let (Some(inner), Some(method)) = (callee.field("value"), callee.field("field")) else {
            // `make_system(3.0)`: what it returns is unknown.
            return vec![Entry {
                schedule: schedule.into(),
                name: short(&callee.text()),
                skip: true,
                ..Entry::default()
            }];
        };
        let parts: Vec<Node> = match inner.kind().as_ref() {
            "tuple_expression" => inner.named_children().collect(),
            _ => vec![inner.clone()],
        };
        let steps: Vec<Vec<Entry>> = parts.iter().map(|part| self.read_group(part, schedule)).collect();
        let argument = node.field("arguments").and_then(|list| list.named_children().next());
        let argument = argument.map(|node| node.text().into_owned()).unwrap_or_default();
        let mut entries = steps.concat();
        match method.text().as_ref() {
            "chain" | "chain_ignore_deferred" if inner.kind() == "tuple_expression" => {
                for (index, step) in steps.iter().enumerate() {
                    for (first, then) in
                        step.iter().flat_map(|first| steps[index + 1..].iter().flatten().map(move |then| (first, then)))
                    {
                        self.order(schedule, &first.name, &then.name);
                    }
                }
            }
            "before" | "before_ignore_deferred" => {
                entries.iter().for_each(|entry| self.order(schedule, &entry.name, &short(&argument)));
            }
            "after" | "after_ignore_deferred" => {
                entries.iter().for_each(|entry| self.order(schedule, &short(&argument), &entry.name));
            }
            "in_set" => {
                let set = short(&argument);
                let edges = self.edges.entry(schedule.into()).or_default();
                for Entry { name, .. } in &entries {
                    edges.push((format!("{set}<"), format!("{name}<")));
                    edges.push((format!("{name}>"), format!("{set}>")));
                }
            }
            "run_if" | "distributive_run_if" => {
                let state = argument.strip_prefix("in_state(").and_then(|rest| rest.strip_suffix(')'));
                let steady = ["not(in_state", "resource_exists", "any_with_component"];
                for entry in &mut entries {
                    entry.states.extend(state.map(String::from));
                    entry.rare |= state.is_none() && !steady.iter().any(|name| argument.starts_with(name));
                }
            }
            "ambiguous_with" | "ambiguous_with_all" | "pipe" => entries.iter_mut().for_each(|entry| entry.skip = true),
            _ => {}
        }
        entries
    }

    /// Systems that overwrite the same field in the same schedule, with no order between them.
    pub fn conflicts(&self) -> Vec<Finding> {
        let mut found: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
        let mut reach: HashMap<(&str, &str), HashSet<&str>> = HashMap::new();
        let writers: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| !entry.skip)
            .filter_map(|entry| match self.systems.get(&entry.name).map(Vec::as_slice) {
                Some([system]) if !system.writes.is_empty() => Some((entry, system)),
                _ => None,
            })
            .collect();
        for (index, (a, first)) in writers.iter().enumerate() {
            for (b, second) in &writers[index + 1..] {
                if a.schedule != b.schedule || a.name == b.name || apart(a, b) {
                    continue;
                }
                let shared: Vec<_> = first
                    .writes
                    .iter()
                    .filter(|(field, replaces)| second.writes.get(*field).is_some_and(|other| *other || **replaces))
                    .map(|(field, _)| field.as_str())
                    .collect();
                if shared.is_empty() {
                    continue;
                }
                let ordered = [(a, b), (b, a)].into_iter().any(|(from, to)| {
                    let seen = reach
                        .entry((&a.schedule, &from.name))
                        .or_insert_with(|| self.reachable(&a.schedule, &from.name));
                    seen.contains(format!("{}<", to.name).as_str())
                });
                if ordered {
                    continue;
                }
                for field in shared {
                    found.entry((&a.schedule, field)).or_default().extend([a.name.as_str(), b.name.as_str()]);
                }
            }
        }
        let findings = found.into_iter().filter_map(|((schedule, field), names)| {
            let system = self.systems.get(*names.last()?)?.first()?;
            let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
            Some(Finding {
                rule: "bevy-unordered-writes".into(),
                category: Category::Race,
                severity: Severity::Medium,
                message: format!(
                    "{} all set `{field}` in {schedule}, and nothing says which runs last.",
                    names.join(", ")
                ),
                help: Some("Order them with .chain(), .before() or .after(), or put them in ordered sets.".into()),
                file: system.file.clone(),
                line: system.line,
                column: system.column,
                snippet: system.snippet.clone(),
                source: "playproof".into(),
                id: String::new(),
            })
        });
        findings.collect()
    }

    /// Everything that surely runs after `name`.
    fn reachable(&self, schedule: &str, name: &str) -> HashSet<&str> {
        let Some(edges) = self.edges.get(schedule) else { return HashSet::new() };
        let (start, mut seen) = (format!("{name}>"), HashSet::new());
        let mut next: Vec<&str> = edges.iter().filter(|(from, _)| *from == start).map(|(_, to)| to.as_str()).collect();
        while let Some(at) = next.pop() {
            if seen.insert(at) {
                // A single system starts and ends at once; a set ends after its members.
                let end = at.strip_suffix('<').map(|name| format!("{name}>")).unwrap_or_default();
                next.extend(edges.iter().filter(|(from, _)| from == at || *from == end).map(|(_, to)| to.as_str()));
            }
        }
        seen
    }
}

/// Two systems in different values of the same state never run in the same frame.
fn apart(a: &Entry, b: &Entry) -> bool {
    a.states.iter().any(|one| {
        b.states
            .iter()
            .any(|other| one != other && one.rsplit_once("::").map(|p| p.0) == other.rsplit_once("::").map(|p| p.0))
    })
}

/// The last part of a path: `hud::draw::<Map>` is `draw`, and a set such as `Step::Input` keeps its type.
fn short(path: &str) -> String {
    let path = path.split("::<").next().unwrap_or(path);
    let mut parts: Vec<_> = path.rsplit("::").map(str::trim).take(2).collect();
    if parts[0].starts_with(|c: char| c.is_lowercase() || c == '_') {
        parts.truncate(1);
    }
    parts.reverse();
    parts.join("::")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEMS: &str = "
        fn pay(mut money: ResMut<Money>) { money.gold = 5; }
        fn tax(mut money: ResMut<Money>) { money.gold -= 1; }
        fn wind(mut money: ResMut<Money>) { money.silver = 1; }";

    fn conflicts(setup: &str) -> usize {
        let code = format!("fn main() {{ App::new(){setup}; }} {SYSTEMS}");
        Facts::read([("main.rs", code.as_str())].into_iter()).conflicts().len()
    }

    #[test]
    fn finds_two_systems_that_set_the_same_field() {
        assert_eq!(conflicts(".add_systems(Update, (pay, tax, wind))"), 1);
        assert_eq!(conflicts(".add_systems(Update, pay).add_systems(Update, tax.run_if(in_state(Mode::Play)))"), 1);
    }

    #[test]
    fn is_quiet_when_an_order_or_a_state_keeps_them_apart() {
        for setup in [
            ".add_systems(Update, (pay, wind))",
            ".add_systems(Update, (pay, tax).chain())",
            ".add_systems(Update, (pay, (wind, tax)).chain())",
            ".add_systems(Update, (pay, wind.after(pay), tax.after(wind)))",
            ".add_systems(Update, (pay, tax.after(pay)))",
            ".add_systems(Update, pay).add_systems(FixedUpdate, tax)",
            ".add_systems(Update, (pay.run_if(in_state(Mode::Play)), tax.run_if(in_state(Mode::Menu))))",
            ".add_systems(Update, (pay, tax.ambiguous_with(pay)))",
            ".configure_sets(Update, (Step::Earn, Step::Spend).chain())
             .add_systems(Update, (pay.in_set(Step::Earn), tax.in_set(Step::Spend)))",
        ] {
            assert_eq!(conflicts(setup), 0, "{setup}");
        }
    }
}
