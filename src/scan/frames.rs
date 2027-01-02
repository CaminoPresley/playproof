//! Which code runs every frame. A slow call matters there, and is fine in a loading screen.
//!
//! It starts at the functions the engine calls each frame, follows calls inside the same file, and leaves out code
//! behind a condition that is true only once in a while, such as a key press or a timer.
use super::language::Lang;
use crate::project::Engine;
use ast_grep_core::tree_sitter::StrDoc;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

pub type Node<'t> = ast_grep_core::Node<'t, StrDoc<Lang>>;

/// How often code runs. A function can be both.
pub type Pace = u8;
/// Once for every picture drawn, so the time between two runs changes.
pub const FRAME: Pace = 1;
/// At a fixed rate, for physics.
pub const FIXED: Pace = 2;
/// Added when no condition at all stands between the engine's call and this function.
pub const ALWAYS: Pace = 4;

/// What stands between some code and the start of its function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Guard {
    None,
    /// A condition that may hold for many frames in a row.
    Sometimes,
    /// A condition that holds once in a while.
    Rare,
}

struct Area {
    range: Range<usize>,
    name: String,
    /// The class or table it belongs to.
    owner: String,
    pace: Pace,
    /// Started from elsewhere and runs over many frames, so a call to it does not run its body each frame.
    spread: bool,
}

pub struct Frames {
    areas: Vec<Area>,
    by_range: HashMap<(usize, usize), usize>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

/// Conditions that hold for one frame, or that someone turns on to look for a bug.
static ONCE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)key_?down|key_?up|button_?down|button_?up|just_?(pressed|released|finished|down|up)|pressed_?this|released_?this|was_?pressed|(?-i:Is\w+Pressed)|triggered|timer|cooldown|elapsed|interval|is_?changed|has_?changed|dirty|debug|verbose|finished|is_?added|frame_?count|\bdelay|is_multiple_of|change_?check|previous|\b(?-i:(m_|_)?(prev|last|was|old)(_|[A-Z]))|%\s*[\w.]+\s*==|\.swap\(|\.take\(\)",
    )
});
/// Code in these does not always run.
static BRANCH: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"if_|^elif|switch|case|^match|catch|except|conditional_expression|ternary|^while_(statement|expression)$")
});
/// "It is there" is true nearly all the time, and "it is missing" nearly never.
static PRESENT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"^\(?\s*([\w.]+\s*(!=|~=|is not)\s*(null|nil|nullptr|None)|(is_instance_valid|IsValid)\([\w.]+\))\s*\)?$")
});
static EMPTY: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^\(?\s*([\w.]+\s*(==|is)\s*(null|nil|nullptr|None)|(!|not )\s*((is_instance_valid|IsValid)\([\w.]+\)|[\w.]+))\s*\)?$",
    )
});
static WORD: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Za-z_]\w*"));
static ASSIGNED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"([A-Za-z_]\w*)\s*(?:\[[^\]\n]*\]\s*)?(?::?=[^=>]|\?\?=|\|\|=|\+=|-=|\+\+|--)"));
static LEAVES: LazyLock<Regex> = LazyLock::new(|| regex(r"\b(return|continue)\b"));
/// Calls that keep a function for later instead of running it now.
static LATER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(connect|once|then|catch|finally|on|addeventlistener|settimeout|setinterval|delay\w*|spawn\w*|defer\w*|oncomplete|onfinish\w*|run|queue\w*|enqueue\w*|subscribe|addlistener|callback|call_deferred|after|schedule\w*|thread|async\w*|bind\w*|register\w*|add_?system\w*|settimer|startnew|post)$",
    )
});
/// Calls that run a function only when a value is still missing.
static MISSING: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(insert_with|unwrap_or_else|or_else|get_or_init|call_once|GetOrAdd|GetOrCreate)$"));
static LUA_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"((Heartbeat|RenderStepped|Stepped|PreRender|PreSimulation|PostSimulation|PreAnimation)\s*:\s*Connect|BindToRenderStep)$",
    )
});
static JS_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(requestAnimationFrame|setAnimationLoop|useFrame|useTick|runRenderLoop|registerBeforeRender|[tT]icker\.add|onBeforeRenderObservable\.add|\bonUpdate)$",
    )
});
static GAME_LOOP: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"WindowShouldClose|isOpen\(\)|is_open\(\)|\b(is_?)?[rR]unning\b|!\s*(quit|done|should_?(quit|close))")
});

impl Frames {
    /// `known` names functions that another file registers to run each frame.
    pub fn find(root: &Node, engine: Engine, known: &HashMap<String, Pace>) -> Self {
        let lang = *root.lang();
        let (mut areas, mut by_range, mut named, mut calls) = (vec![], HashMap::new(), HashMap::new(), vec![]);
        for node in root.dfs() {
            let kind = node.kind();
            if let Some(area) = area(&node, &kind, lang, engine, known) {
                by_range.insert((area.range.start, area.range.end), areas.len());
                areas.push(area);
            }
            if is_call(&kind, lang) {
                if let Some(name) = registered(&node, lang) {
                    named.insert(name, FRAME);
                }
                calls.push(node.clone());
            }
        }
        for area in &mut areas {
            area.pace |= named.get(&area.name).copied().unwrap_or(0);
            area.pace |= if area.pace == 0 { 0 } else { ALWAYS };
        }
        let mut frames = Self { areas, by_range };
        frames.follow(&calls);
        frames
    }

    /// Spreads the pace of each function to the functions it calls every time it runs.
    fn follow(&mut self, calls: &[Node]) {
        let mut edges = vec![];
        for call in calls {
            let Some((from, guard)) = self.enclosing(call) else { continue };
            if guard == Guard::Rare {
                continue;
            }
            let Some(callee) = callee(call) else { continue };
            let text = callee.text();
            let mut parts = text.rsplit(['.', ':', '>']).filter(|part| !part.is_empty() && *part != "-");
            let name = parts.next().unwrap_or_default();
            let owner = &self.areas[from].owner;
            let own =
                parts.next().is_none_or(|part| matches!(part.trim_end_matches('-'), "this" | "self") || part == owner);
            if !own || parts.next().is_some() {
                continue;
            }
            let same = |area: &&(usize, &Area)| area.1.owner == *owner;
            let found: Vec<_> =
                self.areas.iter().enumerate().filter(|(_, area)| area.name == name && !area.spread).collect();
            let to = found.iter().find(same).or_else(|| found.first().filter(|_| found.len() == 1));
            let passes = if guard == Guard::None { Pace::MAX } else { !ALWAYS };
            edges.extend(to.map(|(to, _)| (from, *to, passes)));
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &(from, to, passes) in &edges {
                let pace = self.areas[to].pace | (self.areas[from].pace & passes);
                changed |= pace != self.areas[to].pace;
                self.areas[to].pace = pace;
            }
        }
    }

    /// How often this code runs, and what stands in front of it. None: not every frame.
    pub fn pace(&self, node: &Node) -> Option<(Pace, Guard)> {
        let (area, guard) = self.enclosing(node)?;
        Some((self.areas[area].pace, guard)).filter(|(pace, _)| *pace != 0)
    }

    /// The function this code belongs to, and the conditions between them.
    fn enclosing(&self, node: &Node) -> Option<(usize, Guard)> {
        let (mut child, mut rare, mut sometimes) = (node.clone(), false, false);
        let mut conditions = vec![];
        for parent in node.ancestors() {
            let range = parent.range();
            let kind = parent.kind();
            conditions.extend(child.prev_all().filter_map(early_exit));
            if let Some(&area) = self.by_range.get(&(range.start, range.end)) {
                let body = parent.text();
                rare |= conditions.iter().any(|condition| is_rare(condition, &body));
                sometimes |= conditions.iter().any(|condition| !EMPTY.is_match(condition));
                let guard = if sometimes { Guard::Sometimes } else { Guard::None };
                return Some((area, if rare { Guard::Rare } else { guard }));
            }
            if is_lambda(&kind, *node.lang()) {
                let callee = callee_of(&parent)?;
                if LATER.is_match(&callee) {
                    return None;
                }
                rare |= MISSING.is_match(&callee);
            }
            sometimes |= BRANCH.is_match(&kind)
                && parent.field("condition").is_none_or(|condition| {
                    child.range() != condition.range()
                        && (is_else(&child) || !is_if(&kind) || !PRESENT.is_match(&condition.text()))
                });
            if let Some(condition) = parent.field("condition")
                && is_if(&kind)
                && child.range() != condition.range()
                && !is_else(&child)
                && parent.field("alternative").is_none_or(|other| other.range() != child.range())
            {
                rare |= is_rare(&condition.text(), &child.text());
            }
            rare |= kind.contains("assignment") && ["??=", "||="].iter().any(|sign| parent.text().contains(sign));
            child = parent;
        }
        None
    }
}

fn is_if(kind: &str) -> bool {
    kind.contains("if_") || kind.starts_with("elif")
}

fn is_else(node: &Node) -> bool {
    let kind = node.kind();
    kind.starts_with("else") || kind.starts_with("elif")
}

/// `if (condition) return;`: what follows runs only when the condition is false.
fn early_exit(node: Node) -> Option<String> {
    let node = if node.kind() == "expression_statement" { node.child(0)? } else { node };
    let leaves = is_if(&node.kind()) && LEAVES.is_match(&node.text());
    leaves.then(|| node.field("condition").map(|condition| condition.text().into_owned())).flatten()
}

/// A condition is rare when it names a key press or timer, or when the code behind it turns it off again.
fn is_rare(condition: &str, body: &str) -> bool {
    if ONCE.is_match(condition) {
        return true;
    }
    let assigned: HashSet<_> = ASSIGNED.captures_iter(body).filter_map(|found| Some(found.get(1)?.as_str())).collect();
    WORD.find_iter(condition).any(|word| assigned.contains(word.as_str()))
}

/// The call a function is written into: `list.ForEach` for `list.ForEach(x => ..)`.
fn callee_of(lambda: &Node) -> Option<String> {
    let call = lambda.ancestors().take(3).find(|node| is_call(&node.kind(), *lambda.lang()))?;
    Some(callee(&call)?.text().into_owned())
}

fn is_lambda(kind: &str, lang: Lang) -> bool {
    match lang {
        Lang::Lua => kind == "function_definition",
        _ => matches!(
            kind,
            "lambda_expression"
                | "anonymous_method_expression"
                | "closure_expression"
                | "lambda"
                | "arrow_function"
                | "function_expression"
        ),
    }
}

pub fn is_call(kind: &str, lang: Lang) -> bool {
    match lang {
        Lang::CSharp => kind == "invocation_expression",
        Lang::GDScript => kind == "call",
        Lang::Lua => kind == "function_call",
        _ => kind == "call_expression",
    }
}

/// The part of a call before its arguments.
pub fn callee<'t>(call: &Node<'t>) -> Option<Node<'t>> {
    call.field("function").or_else(|| call.field("name")).or_else(|| call.child(0))
}

/// The name in `requestAnimationFrame(name)` and the like.
fn registered(call: &Node, lang: Lang) -> Option<String> {
    if !is_frame_hook(call, lang) {
        return None;
    }
    let arguments = call.field("arguments")?;
    let last = arguments.named_children().filter(|node| !is_lambda(&node.kind(), lang)).last()?;
    let text = last.text();
    let text = text.split(".bind(").next()?;
    WORD.find_iter(text).last().map(|word| word.as_str().to_string())
}

fn is_frame_hook(call: &Node, lang: Lang) -> bool {
    let hook = match lang {
        Lang::Lua => &LUA_FRAME,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => &JS_FRAME,
        _ => return false,
    };
    callee(call).is_some_and(|callee| hook.is_match(&callee.text()))
}

fn area(node: &Node, kind: &str, lang: Lang, engine: Engine, known: &HashMap<String, Pace>) -> Option<Area> {
    let make =
        |name: String, owner: String, pace, spread| Some(Area { range: node.range(), name, owner, pace, spread });
    if is_lambda(kind, lang) {
        let hooked = node
            .ancestors()
            .take(2)
            .find(|parent| is_call(&parent.kind(), lang))
            .is_some_and(|call| is_frame_hook(&call, lang));
        if hooked {
            return make(String::new(), owner(node), FRAME, false);
        }
        // `const loop = () => ..`, `M.update = function() .. end`
        let holder = node.ancestors().take(2).find(|parent| {
            matches!(
                parent.kind().as_ref(),
                "variable_declarator"
                    | "assignment_expression"
                    | "assignment_statement"
                    | "field_definition"
                    | "public_field_definition"
            )
        })?;
        let text = holder.child(0)?;
        let text = text.text();
        let (table, name) = text.rsplit_once(['.', ':']).unwrap_or(("", &text));
        let pace = by_name(name, "", lang, engine);
        return make(name.into(), if table.is_empty() { owner(node) } else { table.into() }, pace, false);
    }
    if let Some(condition) = node.field("condition")
        && kind.starts_with("while")
    {
        let text = condition.text();
        let waits = || regex(r"(task\.wait|\bwait|Heartbeat:Wait|RenderStepped:Wait|Stepped:Wait)\(\)");
        let game_loop = match (lang, engine) {
            (Lang::Lua, Engine::Roblox) => {
                waits().is_match(&text) || (text == "true" && waits().is_match(&node.text()))
            }
            (Lang::Cpp | Lang::CSharp | Lang::Rust, Engine::Custom) => GAME_LOOP.is_match(&text),
            _ => false,
        };
        return if game_loop { make(String::new(), owner(node), FRAME, false) } else { None };
    }
    if kind == "loop_expression" && node.text().contains("next_frame().await") {
        return make(String::new(), String::new(), FRAME, false);
    }
    let is_function = match lang {
        Lang::CSharp => matches!(kind, "method_declaration" | "local_function_statement"),
        Lang::Cpp | Lang::GDScript => kind == "function_definition",
        Lang::Rust => kind == "function_item",
        Lang::Lua => kind == "function_declaration",
        _ => matches!(kind, "function_declaration" | "method_definition"),
    };
    if !is_function {
        return None;
    }
    let (name, table) = function_name(node, lang)?;
    let parameters = match lang {
        Lang::Cpp => node.field("declarator")?.text(),
        _ => node.field("parameters").map(|list| list.text()).unwrap_or_default(),
    };
    let pace = by_name(&name, &parameters, lang, engine) | known.get(&name).copied().unwrap_or(0);
    let spread = lang == Lang::CSharp
        && node.field("returns").or_else(|| node.field("type")).is_some_and(|kind| {
            let kind = kind.text();
            kind.contains("IEnumerator") || kind.contains("Task")
        });
    make(name, if table.is_empty() { owner(node) } else { table }, pace, spread)
}

/// A function's own name, and the class or table written in front of it.
fn function_name(node: &Node, lang: Lang) -> Option<(String, String)> {
    let name = match lang {
        Lang::Cpp => {
            let mut inner = node.field("declarator")?;
            while let Some(next) = inner.field("declarator") {
                inner = next;
            }
            inner
        }
        _ => node.field("name")?,
    };
    let text = name.text();
    let (table, name) = text.rsplit_once([':', '.']).unwrap_or(("", &text));
    Some((name.into(), table.trim_end_matches(':').into()))
}

fn owner(node: &Node) -> String {
    let class = node.ancestors().find(|parent| {
        matches!(
            parent.kind().as_ref(),
            "class_declaration"
                | "struct_declaration"
                | "class_specifier"
                | "struct_specifier"
                | "class"
                | "class_definition"
        )
    });
    class.and_then(|class| class.field("name")).map(|name| name.text().into_owned()).unwrap_or_default()
}

/// Functions each engine calls by name.
fn by_name(name: &str, parameters: &str, lang: Lang, engine: Engine) -> Pace {
    match (engine, name) {
        (Engine::Unity, "Update" | "LateUpdate" | "OnGUI" | "OnUpdate" | "OnAnimatorMove" | "OnAnimatorIK") => FRAME,
        (Engine::Unity, "FixedUpdate" | "OnTriggerStay" | "OnTriggerStay2D" | "OnCollisionStay") => FIXED,
        (Engine::Godot, "_process" | "_Process") => FRAME,
        (Engine::Godot, "_physics_process" | "_PhysicsProcess" | "_integrate_forces" | "_IntegrateForces") => FIXED,
        (
            Engine::Unreal,
            "Tick" | "TickComponent" | "NativeTick" | "NativeUpdateAnimation" | "DrawHUD" | "TickActor",
        ) => FRAME,
        (Engine::MonoGame, "Update" | "Draw") if parameters.is_empty() || parameters.contains("GameTime") => FRAME,
        (Engine::Love, "update" | "draw") if lang == Lang::Lua => FRAME,
        (Engine::Web, "update" | "preUpdate" | "preupdate" | "postupdate" | "onPreUpdate" | "onPostUpdate") => FRAME,
        (Engine::Custom, "update" | "Update" | "tick" | "Tick" | "render" | "Render" | "draw" | "Draw") => FRAME,
        _ => 0,
    }
}
