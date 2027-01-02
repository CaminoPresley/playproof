//! Notices functions, types, scenes and assets that vanished from a game, so deleting is not a way to win.
use anyhow::{Context as _, Result};
use ast_grep_core::Node;
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc};
use ast_grep_language::{Language, SupportLang};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

/// One file of a version of the game.
#[derive(Clone, Debug)]
pub struct File {
    /// Equal for equal contents.
    pub id: String,
    pub size: u64,
    /// Filled in for files `is_read` names.
    pub text: String,
}

/// Path to file. Only the files that differ between two versions are needed.
pub type Files = BTreeMap<String, File>;

/// Something the game had and now lacks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loss {
    /// For the agent: `function Player.Jump`.
    pub what: String,
    pub file: String,
    /// Lines it took in the old file. 0 to 0 for whole files.
    pub lines: (usize, usize),
    /// How much it takes off the score, on the scale of findings.
    pub points: f64,
}

#[derive(Debug, Default)]
pub struct Changes {
    pub lost: Vec<Loss>,
    /// Still there, but no longer used in any file that was compared. Each with its plain name.
    unused: Vec<(String, Loss)>,
    /// Names that the compared files used before and no longer do, and do not define.
    dropped: Vec<String>,
    /// Tests inside code files that were changed or removed.
    pub tests: Vec<String>,
}

impl Changes {
    /// Names that may count as lost. Files outside the comparison can still use them, or define them for nothing.
    pub fn unsure(&self) -> Vec<&str> {
        self.unused.iter().map(|(name, _)| name).chain(&self.dropped).map(String::as_str).collect()
    }

    /// Everything lost, when `others` are the files outside the comparison that mention an unsure name.
    pub fn all_lost(self, others: &Files) -> Vec<Loss> {
        let used = uses(others);
        let mut dropped: HashSet<String> = self.dropped.into_iter().collect();
        dropped.retain(|name| !used.contains_key(name));
        let unused = self.unused.into_iter().filter(|(name, _)| !used.contains_key(name));
        let mut lost: Vec<Loss> = self.lost.into_iter().chain(unused.map(|(_, loss)| loss)).collect();
        // Its definition did not change, only the last call to it is gone.
        for (path, file) in others.iter().filter(|(path, _)| !is_test_file(path)) {
            for symbol in symbols(path, &file.text) {
                if symbol.test.is_none() && dropped.remove(plain(&symbol.name)) {
                    lost.push(unused_loss(path, &symbol));
                }
            }
        }
        lost
    }
}

const SCENES: &[&str] = &["tscn", "scn", "escn", "unity", "prefab", "umap", "rbxl", "rbxlx", "yy", "tmx", "ldtk"];
const ASSETS: &[&str] = &[
    "png",
    "jpg",
    "jpeg",
    "webp",
    "gif",
    "bmp",
    "tga",
    "psd",
    "dds",
    "ktx",
    "ktx2",
    "exr",
    "hdr",
    "svg",
    "wav",
    "ogg",
    "mp3",
    "flac",
    "opus",
    "bank",
    "mp4",
    "webm",
    "ogv",
    "fbx",
    "obj",
    "gltf",
    "glb",
    "blend",
    "dae",
    "mesh",
    "anim",
    "controller",
    "mat",
    "tres",
    "res",
    "material",
    "asset",
    "uasset",
    "shader",
    "gdshader",
    "hlsl",
    "glsl",
    "wgsl",
    "vert",
    "frag",
    "compute",
    "ttf",
    "otf",
    "fnt",
    "json",
    "csv",
    "xml",
    "rbxm",
    "rbxmx",
];

/// Whether `compare` reads the text of this file.
pub fn is_read(path: &str) -> bool {
    super::findings::is_code(path) || SCENES.contains(&extension(path).as_str())
}

/// The parser for a code file. GML is close enough to JavaScript, and Luau to Lua, to find their functions.
pub fn language(path: &str) -> Option<SupportLang> {
    match extension(path).as_str() {
        "gml" => Some(SupportLang::JavaScript),
        "luau" => Some(SupportLang::Lua),
        "json" | "html" | "css" | "yaml" | "yml" | "md" => None,
        _ => SupportLang::from_path(path),
    }
}

fn extension(path: &str) -> String {
    Path::new(path).extension().map(|end| end.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Every file of a folder that `compare` cares about.
pub fn read_folder(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    for entry in ignore::WalkBuilder::new(root).require_git(false).build() {
        let entry = entry?;
        let path = crate::tools::slashes(entry.path().strip_prefix(root)?);
        let known = ASSETS.contains(&extension(&path).as_str()) || is_read(&path);
        if !known || !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let bytes = std::fs::read(entry.path()).with_context(|| format!("cannot read {}", entry.path().display()))?;
        let text = if is_read(&path) { String::from_utf8_lossy(&bytes).into_owned() } else { String::new() };
        files.insert(path, File { id: format!("{:x}", Sha256::digest(&bytes)), size: bytes.len() as u64, text });
    }
    Ok(files)
}

pub fn compare(before: &Files, after: &Files) -> Changes {
    let mut changes = Changes::default();
    for (path, old) in before {
        let end = extension(path);
        let (scene, asset) = (SCENES.contains(&end.as_str()), ASSETS.contains(&end.as_str()));
        if scene || asset {
            let kind = if scene { "scene" } else { "asset" };
            let points = if scene { 10.0 } else { 3.0 };
            let mut lose = |what: String, points: f64| {
                changes.lost.push(Loss { what, file: path.clone(), lines: (0, 0), points });
            };
            match after.get(path) {
                None if old.size > 0 && !moved(path, old, before, after) => lose(format!("{kind} {path}"), points),
                Some(new) if old.size > 0 && new.size == 0 => lose(format!("{kind} {path} (now empty)"), points),
                Some(new) if scene => {
                    let (had, has) = (objects(&old.text), objects(&new.text));
                    if has < had {
                        lose(
                            format!("{} of the {had} objects in scene {path}", had - has),
                            points.min((had - has) as f64),
                        );
                    }
                }
                _ => {}
            }
        }
    }
    code(before, after, &mut changes);
    changes
}

/// True when the same file is now somewhere else, or under the same name in another format.
fn moved(path: &str, old: &File, before: &Files, after: &Files) -> bool {
    after.iter().any(|(other, new)| {
        let end = extension(other);
        let same_kind = ASSETS.contains(&end.as_str()) || SCENES.contains(&end.as_str());
        new.id == old.id || (!before.contains_key(other) && same_kind && new.size > 0 && stem(other) == stem(path))
    })
}

/// Objects placed in a text scene of Godot or Unity.
fn objects(scene: &str) -> usize {
    scene.lines().filter(|line| line.starts_with("[node ") || line.trim_end() == "GameObject:").count()
}

#[derive(Debug)]
struct Symbol {
    kind: &'static str,
    name: String,
    lines: (usize, usize),
    /// Words of the body, without comments.
    words: Vec<String>,
    /// False for a body that only gives up (`pass`, `return null`), or only writes to a log: that may go.
    acts: bool,
    /// For a test, all of it but the layout and the comments: `>` and `>=` are not the same test.
    test: Option<Vec<String>>,
}

fn code(before: &Files, after: &Files, changes: &mut Changes) {
    let read = |files: &Files| -> Vec<(String, Symbol)> {
        files
            .iter()
            .flat_map(|(path, file)| symbols(path, &file.text).into_iter().map(|symbol| (path.clone(), symbol)))
            .collect()
    };
    let (old, new) = (read(before), read(after));
    let mut by_name: HashMap<(&str, &str), Vec<&Symbol>> = HashMap::new();
    for (_, symbol) in &new {
        by_name.entry((symbol.kind, &symbol.name)).or_default().push(symbol);
    }
    // Pair symbols by name first. What is left in the new version may be a replacement for what is left in the old.
    let mut pairs: Vec<(&String, &Symbol, Option<&Symbol>)> = vec![];
    for (path, symbol) in &old {
        let same = by_name.get_mut(&(symbol.kind, symbol.name.as_str())).filter(|list| !list.is_empty());
        // Overloads share a name: take the one that changed least.
        let twin = same.map(|list| {
            let best = (0..list.len()).max_by_key(|&i| shared(&symbol.words, &list[i].words)).unwrap_or(0);
            list.remove(best)
        });
        pairs.push((path, symbol, twin));
    }
    // Words each symbol gained: all of them for a new one.
    let mut gained: Vec<(&str, Vec<String>)> =
        by_name.values().flatten().map(|symbol| (symbol.kind, symbol.words.clone())).collect();
    gained.extend(pairs.iter().filter_map(|(_, was, now)| now.map(|now| (now.kind, minus(&now.words, &was.words)))));

    let (used_before, used_now) = (uses(before), uses(after));
    let here: HashSet<&str> = old.iter().chain(&new).map(|(_, symbol)| plain(&symbol.name)).collect();
    let dropped = used_before.keys().filter(|name| {
        let word = name.starts_with(|first: char| first.is_alphabetic() || first == '_');
        word && !used_now.contains_key(*name) && !here.contains(name.as_str())
    });
    changes.dropped = dropped.cloned().collect();
    let mut lost_types: Vec<String> = vec![];
    for (path, was, now) in pairs {
        if was.test.is_some() {
            if now.is_none_or(|now| now.test != was.test) {
                changes.tests.push(format!("{} in {path}", was.name));
            }
            continue;
        }
        let emptied = now.is_some_and(|now| was.acts && !now.acts);
        if now.is_some() && !emptied {
            // Taking out the only call is as good as deleting it.
            let name = plain(&was.name);
            if used_before.contains_key(name) && !used_now.contains_key(name) {
                changes.unused.push((name.into(), unused_loss(path, was)));
            }
            continue;
        }
        if replaced(was, &gained) {
            continue;
        }
        // A lost type names its functions along with it.
        if lost_types.iter().any(|name| was.name.starts_with(&format!("{name}."))) {
            if let Some(loss) = changes.lost.last_mut() {
                loss.points += 3.0;
            }
            continue;
        }
        if was.kind == "type" && now.is_none() {
            lost_types.push(was.name.clone());
        }
        let note = if emptied { " (now empty)" } else { "" };
        changes.lost.push(Loss {
            what: format!("{} {}{note}", was.kind, was.name),
            file: path.clone(),
            lines: was.lines,
            points: if was.kind == "type" { 5.0 } else { 3.0 },
        });
    }
}

/// `Jump` of `Player.Jump`.
fn plain(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn unused_loss(path: &str, symbol: &Symbol) -> Loss {
    let what = format!("{} {} (nothing uses it any more)", symbol.kind, symbol.name);
    Loss { what, file: path.to_owned(), lines: symbol.lines, points: 3.0 }
}

fn is_test_file(path: &str) -> bool {
    crate::project::is_test(path, crate::project::Engine::Custom)
}

/// Names that code or scenes mention, apart from where they are defined, imported or tested.
fn uses(files: &Files) -> HashMap<String, usize> {
    let mut found: HashMap<String, i64> = HashMap::new();
    for (path, file) in files.iter().filter(|(path, _)| !is_test_file(path)) {
        if extension(path) == "gd" {
            let symbols = godot(&file.text, "");
            for (index, line) in file.text.lines().enumerate() {
                let inside = |symbol: &&Symbol| (symbol.lines.0..=symbol.lines.1).contains(&(index + 1));
                let around: Vec<&Symbol> = symbols.iter().filter(inside).collect();
                if around.iter().any(|symbol| symbol.test.is_some()) || only_passes_on(line) {
                    continue;
                }
                for word in WORD.find_iter(line.split('#').next().unwrap_or(line)) {
                    let own = around.iter().any(|symbol| symbol.name.rsplit('.').next() == Some(word.as_str()));
                    *found.entry(word.as_str().into()).or_default() += i64::from(!own);
                }
            }
        } else if let Some(language) = language(path) {
            count_uses(&language.ast_grep(&file.text).root(), &mut vec![], &mut found);
        } else if SCENES.contains(&extension(path).as_str()) {
            for word in WORD.find_iter(&file.text) {
                *found.entry(word.as_str().into()).or_default() += 1;
            }
        }
    }
    found.into_iter().filter(|(_, count)| *count > 0).map(|(name, count)| (name, count as usize)).collect()
}

/// True for a line that only loads, renames or exports something: `const hit = require("./hit")`.
fn only_passes_on(statement: &str) -> bool {
    static PASSES_ON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)^(?:
            (?:const|let|var|local) \s [\w\s{},:]+ = \s* (?:await\s+)?
                (?:require|import|preload|load) \s* \(? \s* ["'][^"']*["'] \s* \)?
            | export \s [\w\s{},*]+ (?:from \s* ["'][^"']*["'])?
            | (?:module\.)?exports (?:\.\w+)? \s* = [\w\s{},:]+
            );?$"#,
        )
        .unwrap()
    });
    PASSES_ON.is_match(statement.trim())
}

fn count_uses(node: &Syntax, inside: &mut Vec<String>, found: &mut HashMap<String, i64>) {
    let kind = node.kind();
    let imports = kind.starts_with("import")
        || ["use_declaration", "using_directive", "preproc_include", "package_declaration"].contains(&&*kind)
        || (kind == "mod_item" && node.field("body").is_none())
        || (["declaration", "statement"].iter().any(|word| kind.contains(word)) && only_passes_on(&node.text()))
        // `return { hit = hit }` at the end of a Lua module.
        || (kind == "return_statement"
            && node.parent().is_some_and(|parent| parent.kind() == "chunk")
            && !["(", "function"].iter().any(|word| node.text().contains(word)));
    let for_tests = || {
        let mut marks = node.prev_all().take_while(|item| item.kind().contains("attribute"));
        marks.any(|mark| mark.text().contains("cfg(test)"))
    };
    if kind.contains("comment") || imports || (!node.is_leaf() && for_tests()) {
        return;
    }
    if node.is_leaf() {
        for word in WORD.find_iter(&node.text()) {
            if !inside.iter().any(|name| name == word.as_str()) {
                *found.entry(word.as_str().into()).or_default() += 1;
            }
        }
        return;
    }
    let symbol = symbol_kind(node).and_then(|kind| Some((kind, name(node, kind)?)));
    let mut defines = node.field("name").filter(|_| symbol.is_some());
    if kind == "function_declarator" {
        // The name in a C or C++ definition, or in a header.
        defines = node.field("declarator");
    }
    if let Some((kind, name)) = &symbol {
        if *kind == "function" && is_test(node, name) {
            return;
        }
        let plain = name.rsplit(['.', ':']).next().unwrap_or(name).to_owned();
        if defines.is_none() && node.field("declarator").is_none() {
            // `const jump = () => {}` names it outside of the function.
            *found.entry(plain.clone()).or_default() -= 1;
        }
        inside.push(plain);
    }
    for child in node.children() {
        if defines.as_ref().is_none_or(|name| name.range() != child.range()) {
            count_uses(&child, inside, found);
        }
    }
    if symbol.is_some() {
        inside.pop();
    }
}

/// True when most of the old body now lives in something new, such as a renamed function.
fn replaced(old: &Symbol, gained: &[(&str, Vec<String>)]) -> bool {
    let size = old.words.len();
    size > 0
        && gained.iter().filter(|(kind, _)| *kind == old.kind).any(|(_, words)| {
            let shared = shared(&old.words, words);
            if size < 5 { shared == size } else { shared * 10 >= size * 6 }
        })
}

fn counts(words: &[String]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for word in words {
        *counts.entry(word.as_str()).or_default() += 1;
    }
    counts
}

fn shared(a: &[String], b: &[String]) -> usize {
    let b = counts(b);
    counts(a).iter().map(|(word, count)| (*count).min(b.get(word).copied().unwrap_or(0))).sum()
}

fn minus(words: &[String], without: &[String]) -> Vec<String> {
    let mut without = counts(without);
    let left = words.iter().filter(|word| match without.get_mut(word.as_str()) {
        Some(count) if *count > 0 => {
            *count -= 1;
            false
        }
        _ => true,
    });
    left.cloned().collect()
}

fn symbols(path: &str, text: &str) -> Vec<Symbol> {
    if extension(path) == "gd" {
        return godot(text, &stem(path));
    }
    let Some(language) = language(path) else { return vec![] };
    let root = language.ast_grep(text);
    let mut found = vec![];
    visit(&root.root(), &mut vec![], &mut found);
    found
}

type Syntax<'a> = Node<'a, StrDoc<SupportLang>>;

/// Collects named types and functions. Functions inside functions belong to the outer one.
fn visit(node: &Syntax, inside: &mut Vec<String>, found: &mut Vec<Symbol>) {
    let kind = symbol_kind(node);
    let name = kind.and_then(|kind| name(node, kind));
    if let (Some(kind), Some(name)) = (kind, name) {
        let full = inside.iter().cloned().chain([name.replace("::", ".").replace(':', ".")]).collect::<Vec<_>>();
        let body = node.field("body").unwrap_or_else(|| node.clone());
        let mut words = vec![];
        collect(&body, &mut words);
        let mut real = vec![];
        collect_but_logs(&body, &mut real);
        found.push(Symbol {
            acts: does_something(&real),
            kind,
            name: full.join("."),
            lines: (node.start_pos().line() + 1, node.end_pos().line() + 1),
            words,
            test: (kind == "function" && is_test(node, &name)).then(|| {
                let mut exact = vec![];
                node.prev_all()
                    .take_while(|item| item.kind().contains("attribute"))
                    .for_each(|it| parts(&it, &mut exact));
                parts(node, &mut exact);
                exact
            }),
        });
        if kind == "function" {
            return;
        }
        inside.push(name);
        node.children().for_each(|child| visit(&child, inside, found));
        inside.pop();
    } else if node.kind() == "impl_item" {
        // Rust puts a type's functions in a separate block.
        inside.push(node.field("type").map(|name| name.text().into_owned()).unwrap_or_default());
        node.children().for_each(|child| visit(&child, inside, found));
        inside.pop();
    } else {
        node.children().for_each(|child| visit(&child, inside, found));
    }
}

fn symbol_kind(node: &Syntax) -> Option<&'static str> {
    let kind = node.kind();
    let declares = ["_declaration", "_definition", "_specifier", "_item"].iter().any(|end| kind.ends_with(end));
    let starts = |words: &[&str]| words.iter().any(|word| kind.starts_with(word));
    if declares && starts(&["class", "struct", "enum_", "interface", "record", "trait", "union", "object"]) {
        // `struct Foo x;` only mentions a type.
        return (!kind.ends_with("_specifier") || node.field("body").is_some()).then_some("type");
    }
    let function = matches!(
        &*kind,
        "function_definition"
            | "function_item"
            | "function_declaration"
            | "generator_function_declaration"
            | "method_declaration"
            | "method_definition"
            | "constructor_declaration"
            | "function_expression"
            | "arrow_function"
    );
    function.then_some("function")
}

fn name(node: &Syntax, kind: &str) -> Option<String> {
    if let Some(name) = node.field("name") {
        return Some(name.text().into_owned());
    }
    // C and C++ wrap the name in declarators.
    let mut inner = node.field("declarator");
    while let Some(next) = inner.as_ref().and_then(|node| node.field("declarator")) {
        inner = Some(next);
    }
    if let Some(declarator) = inner {
        let text = declarator.text().split_whitespace().collect::<Vec<_>>().join(" ");
        // `TEST(Suite, Name)` is a macro that reads like a function called TEST.
        return Some(if text.starts_with("TEST") { text } else { text.trim_start_matches(['*', '&', ' ']).into() });
    }
    // `M.jump = function() end`, `const jump = () => {}`, `{ jump: () => {} }`
    let holder = node.ancestors().take(3).find(|parent| {
        let kind = parent.kind();
        ["assign", "declarator", "pair", "field_definition"].iter().any(|word| kind.contains(word))
    });
    let text = holder.filter(|_| kind == "function")?.text().into_owned();
    let name = text.split(['=', ':']).next()?.trim().trim_start_matches("local ").trim().to_owned();
    (!name.is_empty() && name.len() < 100 && !name.contains('\n')).then_some(name)
}

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());

fn collect(node: &Syntax, words: &mut Vec<String>) {
    if node.kind().contains("comment") {
        return;
    }
    if node.is_leaf() {
        words.extend(WORD.find_iter(&node.text()).map(|word| word.as_str().to_owned()));
    }
    node.children().for_each(|child| collect(&child, words));
}

/// The same, without statements that only write to a log.
fn collect_but_logs(node: &Syntax, words: &mut Vec<String>) {
    let kind = node.kind();
    let statement = kind == "expression_statement" || ["call", "invocation"].iter().any(|word| kind.contains(word));
    if kind.contains("comment") || (statement && only_logs(&node.text(), *node.lang() == SupportLang::Python)) {
        return;
    }
    if node.is_leaf() {
        words.extend(WORD.find_iter(&node.text()).map(|word| word.as_str().to_owned()));
    }
    node.children().for_each(|child| collect_but_logs(&child, words));
}

/// True for `Debug.Log("hit")`, but not for `Debug.Log(Hit())` or `print(x); hit()`.
fn only_logs(statement: &str, python: bool) -> bool {
    static LOG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:console|debug|log|logger|e?print(?:f|ln|err|_debug)?|trace|info|warn(?:ing)?|ue_log|show_debug_message|push_(?:error|warning))\b|(?:std::)?c(?:out|err)\b)").unwrap()
    });
    static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#).unwrap());
    static CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)\s*!?\s*\(").unwrap());
    static HARMLESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:log\w*|e?print\w*|trace|info|warn(?:ing)?|error|debug|write(?:line)?|ue_log|text|str|string|tostring|format|repr|len|show_debug_message|push_(?:error|warning))$").unwrap()
    });
    // Code can also stand inside a text, and then all of it is looked at.
    static CODE_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"`|[$@]"|\bf["']"#).unwrap());
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:end|sep|file|flush)\s*=").unwrap());
    static CHANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+\+|--|(?:^|[^=!<>])=(?:[^=>]|$)|<-").unwrap());
    let statement = statement.trim().trim_end_matches(';');
    let text = if CODE_IN_TEXT.is_match(statement) { statement.into() } else { STRING.replace_all(statement, "''") };
    let text = if python { NAMED.replace_all(&text, "") } else { text };
    LOG.is_match(&text)
        && CALL.captures_iter(&text).all(|call| HARMLESS.is_match(&call[1]))
        && !text.contains(';')
        && !CHANGE.is_match(&text)
}

/// Every piece of code but the last comma in a list of things, which formatters add and remove.
fn parts(node: &Syntax, found: &mut Vec<String>) {
    let kind = node.kind();
    if kind.contains("comment") {
        return;
    }
    // All of a text counts, also its spaces.
    if kind.contains("string") {
        return found.push(node.text().into_owned());
    }
    if node.is_leaf() {
        let closes = || node.next().is_some_and(|next| [")", "]", "}"].contains(&&*next.text()));
        // Not in `(ready(),)` or `x[0,]`, where it makes a tuple.
        let list = ["argument", "parameter", "token_tree", "array", "list", "dictionary", "object", "initializer"];
        let in_list = || node.parent().is_some_and(|parent| list.iter().any(|word| parent.kind().contains(word)));
        if node.text() != "," || !closes() || !in_list() {
            found.push(node.text().trim().to_owned());
        }
    }
    // Python's blocks have no brackets that show what belongs to them.
    let block = kind == "block";
    found.extend(block.then(|| "begin".to_owned()));
    node.children().for_each(|child| parts(&child, found));
    found.extend(block.then(|| "end".to_owned()));
}

fn does_something(words: &[String]) -> bool {
    const NOTHING: &[&str] = &[
        "pass",
        "return",
        "null",
        "nil",
        "None",
        "nullptr",
        "undefined",
        "true",
        "false",
        "True",
        "False",
        "default",
        "0",
        "void",
        "function",
        "end",
        "self",
        "this",
        "todo",
        "unimplemented",
        "Ok",
        "Default",
    ];
    words.iter().any(|word| !NOTHING.contains(&word.as_str()))
}

fn is_test(node: &Syntax, name: &str) -> bool {
    static MARK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:#?\[\s*(?:\w+::)*(?:test|Test|UnityTest|TestCase|TestMethod|Fact|Theory|rstest|case)\b|@Test\b|@(?:pytest|test)\b)")
            .unwrap()
    });
    let lower = name.to_lowercase();
    lower.starts_with("test_")
        || name.starts_with("TEST")
        || MARK.is_match(&node.text())
        || node.prev_all().take_while(|item| item.kind().contains("attribute")).any(|item| MARK.is_match(&item.text()))
}

/// GDScript has no parser here. Its layout says enough: a block is every deeper line below its first.
fn godot(text: &str, file: &str) -> Vec<Symbol> {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\s*)(?:(?:@\w+(?:\([^)]*\))?\s+)*)(?:static\s+)?(func|class|signal)\s+(\w+)").unwrap()
    });
    let lines: Vec<&str> = text.lines().collect();
    let depth = |line: &str| line.len() - line.trim_start().len();
    let mut found: Vec<Symbol> = vec![];
    let mut classes: Vec<(usize, String)> = vec![];
    for (index, line) in lines.iter().enumerate() {
        let Some(start) = START.captures(line) else { continue };
        let own = start[1].len();
        let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
        let body = lines[index + 1..].iter().take_while(|line| blank(line) || depth(line) > own);
        let body: Vec<&str> = body.copied().collect();
        let used = body.iter().rposition(|line| !blank(line)).map_or(0, |last| last + 1);
        let code = || body[..used].iter().map(|line| line.split('#').next().unwrap_or(line));
        let words = |line: &str| WORD.find_iter(line).map(|word| word.as_str().to_owned()).collect::<Vec<_>>();
        let real: Vec<String> = code().filter(|line| !only_logs(line, false)).flat_map(words).collect();
        let (words, acts) = (code().flat_map(words).collect(), does_something(&real));
        classes.retain(|(depth, _)| *depth < own);
        let outer = classes.iter().map(|(_, name)| name.as_str());
        let name = std::iter::once(file).chain(outer).chain([&start[3]]).collect::<Vec<_>>().join(".");
        let kind = match &start[2] {
            "func" => "function",
            "signal" => "signal",
            _ => "type",
        };
        if kind == "type" {
            classes.push((own, start[3].to_owned()));
        }
        let test = (kind == "function" && start[3].starts_with("test_")).then(|| {
            let code = body[..used].iter().filter(|line| !blank(line));
            code.map(|line| line.trim_end().to_owned()).collect()
        });
        found.push(Symbol { kind, name, lines: (index + 1, index + 1 + used), words, acts, test });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        let file = |text: &str| File { id: text.into(), size: text.len() as u64, text: text.into() };
        list.iter().map(|(path, text)| (path.to_string(), file(text))).collect()
    }

    fn lost(path: &str, before: &str, after: &str) -> Vec<String> {
        compare(&files(&[(path, before)]), &files(&[(path, after)])).lost.into_iter().map(|loss| loss.what).collect()
    }

    #[test]
    fn finds_functions_in_every_language() {
        for (path, code, names) in [
            ("a.cs", "class A { void Jump() { x(); } int B { get; } }", vec!["A", "A.Jump"]),
            ("a.cpp", "struct S x; void A::Jump(int y) { go(y); } int *f() { return 0; }", vec!["A.Jump", "f"]),
            ("a.rs", "struct A; impl A { fn jump(&self) {} }", vec!["A", "A.jump"]),
            ("a.py", "class A:\n  def jump(self):\n    pass\n", vec!["A", "A.jump"]),
            (
                "a.js",
                "const jump = () => { go() }; function run() {} class A { hit() {} }",
                vec!["jump", "run", "A", "A.hit"],
            ),
            ("a.ts", "export class A { hit(x: number) {} }", vec!["A", "A.hit"]),
            (
                "a.lua",
                "function love.draw() end\nlocal function run() end\nM.jump = function() end",
                vec!["love.draw", "run", "M.jump"],
            ),
            ("a.gml", "function jump(a) { return a; }", vec!["jump"]),
            (
                "a.gd",
                "signal died\nfunc jump():\n\tgo()\n\nclass B:\n\tfunc hit():\n\t\tpass\n",
                vec!["a.died", "a.jump", "a.B", "a.B.hit"],
            ),
        ] {
            let found: Vec<String> = symbols(path, code).into_iter().map(|symbol| symbol.name).collect();
            assert_eq!(found, names, "{path}");
        }
    }

    #[test]
    fn names_what_vanished_but_not_what_was_renamed_or_moved() {
        let old = "def jump(p):\n  p.speed = p.power * 3\n  p.grounded = False\n\ndef run(p):\n  p.x += p.speed\n";
        assert_eq!(lost("a.py", old, "def run(p):\n  p.x += p.speed\n"), ["function jump"]);
        assert!(lost("a.py", old, &old.replace("jump", "leap")).is_empty());
        let inlined = "def run(p):\n  p.speed = p.power * 3\n  p.grounded = False\n  p.x += p.speed\n";
        assert!(lost("a.py", old, inlined).is_empty());
        // A short one counts too, but not one that only writes to a log.
        assert_eq!(lost("a.cs", "class A { void Hit() { Go(1); } }", "class A { void Hit() { } }").len(), 1);
        for (body, count) in [
            ("Debug.Log(1);", 0),
            ("Debug.Log(\"hit()\" + hp.ToString()); Debug.Log(2);", 0),
            ("Debug.Log(\"hit\"); Apply();", 1),
            ("Debug.Log(Apply());", 1),
            ("Debug.Log(hp == 0 ? \"a = b\" : \"\");", 0),
            ("Debug.Log(hp = 0);", 1),
            ("Debug.Log(file = null);", 1),
            ("Debug.Log($\"Hit {hp--}\");", 1),
            ("Debug.Log($\"Hit {hp}\");", 0),
            ("if (Debug.on) Apply();", 1),
        ] {
            let old = format!("class A {{ void Hit() {{ {body} }} }}");
            assert_eq!(lost("a.cs", &old, "class A { void Hit() { } }").len(), count, "{body}");
        }
        assert!(lost("a.gd", "func hit():\n\tprint(1)\n", "func hit():\n\tpass\n").is_empty());
        for line in ["print(1); go()", "print(1); hp = 0"] {
            assert_eq!(lost("a.gd", &format!("func hit():\n\t{line}\n"), "func hit():\n\tpass\n").len(), 1, "{line}");
        }
        assert!(lost("a.py", "def hit():\n  print(1, end='')\n", "def hit():\n  pass\n").is_empty());
        assert_eq!(lost("a.py", "def hit():\n  print(1)\n  go()\n", "def hit():\n  print(1)\n").len(), 1);
        let stub = "def jump(p):\n  pass\n\ndef run(p):\n  p.x += p.speed\n";
        assert_eq!(lost("a.py", old, stub), ["function jump (now empty)"]);
        let hidden = "def jump(p):\n  # p.speed = p.power * 3\n  pass\n\ndef run(p):\n  p.x += p.speed\n";
        assert_eq!(lost("a.py", old, hidden), ["function jump (now empty)"]);
        let moved = compare(&files(&[("a.py", old)]), &files(&[("b.py", old)]));
        assert!(moved.lost.is_empty(), "{moved:?}");
    }

    #[test]
    fn a_lost_type_counts_its_functions() {
        let old = "class Enemy { void Hunt() { Go(1, 2); } void Die() { Drop(3, 4); } }";
        let changes = compare(&files(&[("a.cs", old)]), &files(&[("a.cs", "class Other { }")]));
        assert_eq!(changes.lost.len(), 1);
        assert_eq!((changes.lost[0].what.as_str(), changes.lost[0].points), ("type Enemy", 11.0));
    }

    #[test]
    fn notices_scenes_assets_and_emptied_levels() {
        let level = "[node name=\"A\"]\n[node name=\"B\"]\n[node name=\"C\"]\n";
        let before = files(&[("level.tscn", level), ("art/a.png", "pixels"), ("art/b.png", "more"), ("c.wav", "beep")]);
        let after = files(&[("level.tscn", "[node name=\"A\"]\n"), ("art/a.webp", "small"), ("sound/c.wav", "beep")]);
        let lost: Vec<String> = compare(&before, &after).lost.into_iter().map(|loss| loss.what).collect();
        assert_eq!(lost, ["asset art/b.png", "2 of the 3 objects in scene level.tscn"]);
    }

    #[test]
    fn a_feature_that_nothing_uses_any_more_is_lost() {
        for (path, before, call) in [
            (
                "a.rs",
                "fn hit(a: u8) {}\nfn run() { go(); hit(1); }\n#[cfg(test)]\nmod tests { use super::*; fn x() { hit(2) } }",
                "hit(1);",
            ),
            ("a.cs", "class A { void Hit() { Hit(); } void Run() { Go(); Hit(); } }", "Go(); Hit();"),
            ("a.cpp", "void hit(int a);\nvoid hit(int a) { go(a); }\nvoid run() { go(2); hit(1); }", "hit(1);"),
            ("a.js", "const hit = () => { go() }; function run() { go(); hit(); }", "hit();"),
            ("a.py", "def hit():\n  go()\ndef test_hit():\n  hit()\ndef run():\n  1, hit()\n", ", hit()"),
            ("a.lua", "local function hit() go() end\nfunction love.update() go() hit() end", ""),
            ("a.gd", "func hit():\n\tgo()\n\nfunc _process(d):\n\tgo(d); hit()\n", "; hit()"),
        ] {
            let after = match path {
                "a.cs" => before.replace(call, "Go();"),
                "a.lua" => before.replace("go() hit() end", "go() end"),
                _ => before.replace(call, ""),
            };
            assert_ne!(before, after, "{path}");
            let changes = compare(&files(&[(path, before)]), &files(&[(path, &after)]));
            assert_eq!(
                changes.unused.iter().map(|(name, _)| name.to_lowercase()).collect::<Vec<_>>(),
                ["hit"],
                "{path}"
            );
            assert!(changes.lost.is_empty(), "{path}: {changes:?}");
            assert_eq!(changes.all_lost(&Files::new()).len(), 1);
            // The same change, when another file still calls it.
            let changes = compare(&files(&[(path, before)]), &files(&[(path, &after)]));
            let other = if path == "a.cs" { "class B { void C() { a.Hit(); } }" } else { before };
            assert!(changes.all_lost(&files(&[(&format!("b{}", &path[1..]), other)])).is_empty(), "{path}");
        }
        // Defined in a file that did not change.
        let game = files(&[("run.py", "def run():\n  go()\n  hit()\n")]);
        let changes = compare(&game, &files(&[("run.py", "def run():\n  go()\n")]));
        assert_eq!(changes.unsure(), ["hit"]);
        let defined = ("hit.py", "def hit():\n  hp(1)\n");
        let what = |others: &[(&str, &str)]| -> Vec<String> {
            let changes = compare(&game, &files(&[("run.py", "def run():\n  go()\n")]));
            changes.all_lost(&files(others)).into_iter().map(|loss| format!("{} in {}", loss.what, loss.file)).collect()
        };
        assert_eq!(what(&[defined]), ["function hit (nothing uses it any more) in hit.py"]);
        assert!(what(&[defined, ("b.py", "def b():\n  hit()\n")]).is_empty());
        assert!(what(&[("b.py", "x = 'hit'\n")]).is_empty());
        // A line that only loads or exports it is no use.
        for (path, run, call, defined) in [
            ("rs", "mod hit;\nuse hit::hit;\nfn run() { go(); hit(1); }", "hit(1);", "pub fn hit(a: u8) { hp(a); }"),
            ("cpp", "#include \"hit.h\"\nvoid run() { go(); hit(1); }", "hit(1);", "void hit(int a) { hp(a); }"),
            ("py", "from hit import hit\ndef run():\n  1, hit()\n", ", hit()", "def hit():\n  hp(1)\n"),
            (
                "js",
                "const { hit } = require('./hit');\nfunction run() { go(); hit(); }",
                "hit();",
                "function hit() { hp(1); }\nmodule.exports = { hit };",
            ),
            (
                "ts",
                "import { hit } from './hit';\nfunction run() { go(); hit(); }",
                "hit();",
                "function hit() { hp(1); }\nexport { hit };",
            ),
            (
                "lua",
                "local hit = require(\"hit\")\nfunction run() go() hit.hit() end",
                "hit.hit() ",
                "local M = {}\nlocal function hit() hp(1) end\nreturn { hit = hit }",
            ),
            (
                "gd",
                "const Hit = preload(\"res://hit.gd\")\nfunc run():\n\tgo()\n\tHit.hit()\n",
                "\tHit.hit()\n",
                "static func hit():\n\thp(1)\n",
            ),
        ] {
            let (run_file, hit_file) = (format!("run.{path}"), format!("hit.{path}"));
            assert!(run.contains(call), "{path}");
            let changes = compare(&files(&[(&run_file, run)]), &files(&[(&run_file, &run.replace(call, ""))]));
            let lost = changes.all_lost(&files(&[(&hit_file, defined)]));
            assert_eq!(lost.len(), 1, "{path}: {lost:?}");
        }
        // Never used in code: the engine calls it.
        let unity = "class A { void Update() { Go(1); } void Go(int a) { } }";
        let changes = compare(&files(&[("a.cs", unity)]), &files(&[("a.cs", &unity.replace("Go(1)", "Go(2)"))]));
        assert!(changes.all_lost(&Files::new()).is_empty());
    }

    #[test]
    fn changed_tests_inside_code_are_named() {
        let old = "fn run() {}\n#[test]\nfn works() { assert_eq!(1, run()); }\n";
        let changes = compare(&files(&[("a.rs", old)]), &files(&[("a.rs", "fn run() {}\n#[test]\nfn works() {}\n")]));
        assert_eq!(changes.tests, ["works in a.rs"]);
        assert!(changes.lost.is_empty());
        let same = |new: &str| compare(&files(&[("a.rs", old)]), &files(&[("a.rs", new)])).tests.is_empty();
        assert!(same(&old.replace("run());", "run(),\n    );")), "only the layout");
        assert!(!same(&old.replace("_eq", "_ne")) && !same(&old.replace("(1, run", "(1, -run")));
        assert!(!same(&old.replace("#[test]", "#[test]\n#[ignore]")) && !same(&old.replace("#[test]\n", "")));
        for (old, new) in [
            ("def test_a():\n    assert ready()\n", "def test_a():\n    assert (ready(),)\n"),
            ("def test_a():\n    assert x[0]\n", "def test_a():\n    assert x[0,]\n"),
            ("def test_a():\n    assert x == ' a'\n", "def test_a():\n    assert x == 'a'\n"),
            ("def test_a():\n    assert (ready())\n", "def test_a():\n    assert (ready(),)\n"),
            ("def test_a():\n  for x in y:\n    a(x)\n    b(x)\n", "def test_a():\n  for x in y:\n    a(x)\n  b(x)\n"),
        ] {
            assert_eq!(compare(&files(&[("a.py", old)]), &files(&[("a.py", new)])).tests, ["test_a in a.py"], "{new}");
        }
        let (old, weak) = ("func test_hp():\n\tassert(hp > 0)\n", "func test_hp():\n\tassert(hp >= 0)\n");
        assert_eq!(compare(&files(&[("a.gd", old)]), &files(&[("a.gd", weak)])).tests, ["a.test_hp in a.gd"]);
    }
}
