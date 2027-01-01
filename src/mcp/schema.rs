//! Turns a command's own options into a tool's input, and a tool call back into arguments.
//! Made from the command line itself, so the two cannot drift apart.
use super::Served;
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Arg, ArgAction, Command};
use rmcp::model::JsonObject;
use serde_json::{Map, Value, json};
use std::any::TypeId;

const SUBCOMMAND: &str = "subcommand";
const TIMEOUT: &str = "timeout_seconds";
const FOLDER: &str = "run_in";

/// A tool call, ready to run.
#[derive(Debug)]
pub struct Call {
    pub arguments: Vec<String>,
    /// How many seconds the agent allows.
    pub seconds: Option<u64>,
    /// Where to run it. Some commands work on the folder they run in.
    pub folder: Option<String>,
}

impl Served {
    /// The options an agent may use.
    fn options<'a>(&self, command: &'a Command) -> impl Iterator<Item = &'a Arg> + use<'a> {
        let hidden = self.hidden;
        command.get_arguments().filter(move |arg| {
            let id = arg.get_id().as_str();
            !arg.is_hide_set() && !["help", "version"].contains(&id) && !hidden.contains(&id)
        })
    }

    fn subcommands(&self) -> Vec<&Command> {
        let shown = |it: &&Command| !it.is_hide_set() && it.get_name() != "help";
        self.command.get_subcommands().filter(shown).collect()
    }
}

fn is_flag(arg: &Arg) -> bool {
    !arg.get_action().takes_values()
}

fn is_list(arg: &Arg) -> bool {
    matches!(arg.get_action(), ArgAction::Append) || arg.get_num_args().is_some_and(|count| count.max_values() > 1)
}

fn about(arg: &Arg) -> String {
    arg.get_help().map(|text| text.to_string()).unwrap_or_default()
}

fn property(arg: &Arg) -> Value {
    if is_flag(arg) {
        return json!({ "type": "boolean" });
    }
    let kind = arg.get_value_parser().type_id();
    let is = |types: &[TypeId]| types.iter().any(|one| kind == *one);
    let whole = [TypeId::of::<u64>(), TypeId::of::<u32>(), TypeId::of::<u16>(), TypeId::of::<u8>()];
    let sizes = [TypeId::of::<usize>(), TypeId::of::<i64>(), TypeId::of::<i32>(), TypeId::of::<isize>()];
    let mut one = if is(&whole) || is(&sizes) {
        json!({ "type": "integer" })
    } else if is(&[TypeId::of::<f64>(), TypeId::of::<f32>()]) {
        json!({ "type": "number" })
    } else if is(&[TypeId::of::<bool>()]) {
        json!({ "type": "boolean" })
    } else {
        json!({ "type": "string" })
    };
    let choices = arg.get_possible_values();
    if one["type"] == "string" && !choices.is_empty() {
        one["enum"] = choices.iter().map(|value| value.get_name()).collect();
    }
    if is_list(arg) { json!({ "type": "array", "items": one }) } else { one }
}

/// The JSON Schema of a tool's input.
pub fn input(tool: &Served) -> JsonObject {
    let mut properties = Map::new();
    let mut required = vec![];
    let subcommands = tool.subcommands();
    if !subcommands.is_empty() {
        let names: Vec<_> = subcommands.iter().map(|it| it.get_name()).collect();
        let lines = subcommands.iter().map(|it| {
            let about = it.get_about().map(|text| text.to_string()).unwrap_or_default();
            format!("{}: {about}", it.get_name())
        });
        let about = lines.collect::<Vec<_>>().join("\n");
        properties.insert(SUBCOMMAND.into(), json!({ "type": "string", "enum": names, "description": about }));
        required.push(SUBCOMMAND.to_string());
    }
    for command in std::iter::once(&tool.command).chain(subcommands) {
        let top = std::ptr::eq(command, &tool.command);
        for arg in tool.options(command) {
            let id = arg.get_id().to_string();
            let mut text = about(arg);
            if let [default] = arg.get_default_values()
                && !is_flag(arg)
            {
                text += &format!(" (default: {})", default.to_string_lossy());
            }
            if top && arg.is_required_set() {
                required.push(id.clone());
            } else if !top {
                let needed = if arg.is_required_set() { ", required" } else { "" };
                text = format!("For {}{needed}: {text}", command.get_name());
            }
            // Two subcommands may share an option.
            match properties.get_mut(&id) {
                Some(Value::Object(known)) => {
                    let before = known["description"].as_str().unwrap_or_default();
                    known["description"] = format!("{before}\n{text}").into();
                }
                _ => {
                    let mut property = property(arg);
                    property["description"] = text.into();
                    properties.insert(id, property);
                }
            }
        }
    }
    let text = "Run the command in this folder, as if after `cd`: the game's folder, for commands that take no path";
    properties.insert(FOLDER.into(), json!({ "type": "string", "description": text }));
    let text = format!("Stop it after this many seconds (default: {})", tool.minutes * 60);
    properties.insert(TIMEOUT.into(), json!({ "type": "integer", "minimum": 1, "description": text }));
    let schema = json!({
        "type": "object", "properties": properties, "required": required, "additionalProperties": false
    });
    match schema {
        Value::Object(schema) => schema,
        _ => unreachable!("written as an object above"),
    }
}

/// The command line for a tool call.
pub fn arguments(tool: &Served, mut given: JsonObject) -> Result<Call> {
    // An agent that writes null means "not set".
    given.retain(|_, value| !value.is_null());
    let seconds = match given.remove(TIMEOUT) {
        Some(value) => {
            let seconds = value.as_f64().filter(|it| *it >= 1.0 && *it <= 1e7);
            Some(seconds.with_context(|| format!("{TIMEOUT} must be a number of seconds, 1 or more"))? as u64)
        }
        None => None,
    };
    let folder = match given.remove(FOLDER) {
        Some(Value::String(folder)) if std::path::Path::new(&folder).is_dir() => Some(folder),
        Some(other) => bail!("{FOLDER} is not a folder: {other}"),
        None => None,
    };
    let mut line = vec!["--json".to_string(), tool.command.get_name().to_string()];
    line.extend(tool.fixed.iter().map(|it| it.to_string()));
    push_options(tool, &tool.command, &mut given, &mut line)?;
    let subcommands = tool.subcommands();
    let mut chosen = &tool.command;
    if !subcommands.is_empty() {
        let names = subcommands.iter().map(|it| it.get_name()).collect::<Vec<_>>().join(", ");
        let name = given.remove(SUBCOMMAND).with_context(|| format!("{SUBCOMMAND} is missing: use one of {names}"))?;
        let found = subcommands.into_iter().find(|it| name == it.get_name());
        chosen = found.with_context(|| format!("{name} is not a {SUBCOMMAND}: use one of {names}"))?;
        line.push(chosen.get_name().into());
        push_options(tool, chosen, &mut given, &mut line)?;
    }
    push_positionals(tool, chosen, &mut given, &mut line)?;
    if let Some(unknown) = given.keys().next() {
        let known: Vec<_> = tool.options(chosen).map(|arg| arg.get_id().as_str()).chain([FOLDER, TIMEOUT]).collect();
        bail!("{} {} has no option {unknown}. It has: {}", tool.name, chosen.get_name(), known.join(", "));
    }
    Ok(Call { arguments: line, seconds, folder })
}

fn push_options(tool: &Served, command: &Command, given: &mut JsonObject, line: &mut Vec<String>) -> Result<()> {
    for arg in tool.options(command).filter(|arg| !arg.is_positional()) {
        let id = arg.get_id().as_str();
        let Some(value) = given.remove(id) else { continue };
        let name = match (arg.get_long(), arg.get_short()) {
            (Some(long), _) => format!("--{long}"),
            (None, Some(short)) => format!("-{short}"),
            (None, None) => continue,
        };
        if is_flag(arg) {
            if value.as_bool().with_context(|| format!("{id} must be true or false"))? {
                line.push(name);
            }
            continue;
        }
        // Joined with `=`, so a value that starts with a dash stays a value.
        line.extend(values(arg, value)?.into_iter().map(|value| format!("{name}={value}")));
    }
    Ok(())
}

fn push_positionals(tool: &Served, command: &Command, given: &mut JsonObject, line: &mut Vec<String>) -> Result<()> {
    let (mut before, mut after, mut missing) = (vec![], vec![], None);
    for arg in tool.options(command).filter(|arg| arg.is_positional()) {
        let id = arg.get_id().as_str();
        let Some(value) = given.remove(id) else {
            missing = missing.or(Some(id));
            continue;
        };
        let values = values(arg, value)?;
        if arg.is_last_set() {
            after = values;
        } else if !values.is_empty() {
            // Without the earlier one, this value would be taken for it.
            ensure!(missing.is_none(), "{id} also needs {}", missing.unwrap_or_default());
            before.extend(values);
        }
    }
    // After `--` nothing is read as an option, whatever it starts with.
    if after.is_empty() {
        if !before.is_empty() {
            line.push("--".into());
        }
        line.extend(before);
    } else {
        let odd = before.iter().find(|value| value.starts_with('-'));
        ensure!(odd.is_none(), "{:?} looks like an option. Write a path as ./{0}", odd.map_or("", |it| it));
        line.extend(before);
        line.push("--".into());
        line.extend(after);
    }
    Ok(())
}

fn values(arg: &Arg, value: Value) -> Result<Vec<String>> {
    let id = arg.get_id();
    let text = |value: Value| match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(value) => Ok(value.to_string()),
        other => bail!("{id} has a value of the wrong kind: {other}"),
    };
    match value {
        Value::Array(values) => {
            ensure!(is_list(arg), "{id} takes one value, not a list");
            values.into_iter().map(text).collect()
        }
        value => Ok(vec![text(value)?]),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Effect, served};
    use super::*;
    use clap::{Args, Subcommand};

    #[derive(Args)]
    #[allow(dead_code)]
    struct Flat {
        /// The game's folder
        path: String,
        #[arg(long, default_value_t = 5)]
        runs: usize,
        #[arg(long)]
        lag: Option<f64>,
        #[arg(long)]
        deep: bool,
        #[arg(long)]
        category: Vec<crate::report::Category>,
        #[arg(last = true)]
        command: Vec<String>,
    }

    #[derive(Args)]
    struct Nested {
        #[command(subcommand)]
        _action: Action,
    }

    #[derive(Subcommand)]
    #[allow(dead_code)]
    enum Action {
        /// Begin
        Start { path: String },
        /// Judge
        Try {
            path: String,
            #[arg(long)]
            note: Option<String>,
        },
    }

    fn tool<T: Args>() -> Served {
        let mut command = T::augment_args(Command::new("demo"));
        command.build();
        Served { name: "demo", command, fixed: &[], hidden: &[], about: "", effect: Effect::Reads, minutes: 1 }
    }

    fn line(tool: &Served, given: Value) -> Result<String> {
        let Value::Object(given) = given else { panic!("not an object") };
        arguments(tool, given).map(|call| call.arguments.join(" "))
    }

    #[test]
    fn a_schema_has_the_types_of_the_command_line() {
        let schema = Value::Object(input(&tool::<Flat>()));
        let kind = |name: &str| schema["properties"][name]["type"].as_str().unwrap().to_string();
        assert_eq!(["path", "runs", "lag", "deep"].map(kind), ["string", "integer", "number", "boolean"]);
        let category = &schema["properties"]["category"];
        assert_eq!(category["items"]["enum"], json!(["race", "bug", "performance"]), "{category}");
        assert_eq!(schema["required"], json!(["path"]));
        assert!(schema["properties"]["runs"]["description"].as_str().unwrap().contains("default: 5"));
    }

    #[test]
    fn a_call_becomes_the_same_command_line() {
        let flat = tool::<Flat>();
        let given = json!({ "path": "g", "runs": 3, "lag": 0.5, "deep": true, "category": ["race", "bug"] });
        let expected = "--json demo --runs=3 --lag=0.5 --deep --category=race --category=bug -- g";
        assert_eq!(line(&flat, given).unwrap(), expected);
        let given = json!({ "path": "g", "deep": false, "lag": null, "command": ["game", "--fast"] });
        assert_eq!(line(&flat, given).unwrap(), "--json demo g -- game --fast");
        // A value can never become an option.
        assert_eq!(line(&flat, json!({ "path": "--deep" })).unwrap(), "--json demo -- --deep");
        assert!(line(&flat, json!({ "path": "--deep", "command": ["x"] })).is_err());
        assert!(line(&flat, json!({ "path": "g", "depe": true })).unwrap_err().to_string().contains("no option depe"));
        assert!(line(&flat, json!({ "path": ["a", "b"] })).is_err());
    }

    #[test]
    fn subcommands_share_one_tool() {
        let nested = tool::<Nested>();
        let schema = Value::Object(input(&nested));
        assert_eq!(schema["properties"]["subcommand"]["enum"], json!(["start", "try"]));
        let given = json!({ "subcommand": "try", "path": "g", "note": "-x" });
        assert_eq!(line(&nested, given).unwrap(), "--json demo try --note=-x -- g");
        assert!(line(&nested, json!({})).unwrap_err().to_string().contains("start, try"));
        assert!(line(&nested, json!({ "subcommand": "start", "note": "x" })).is_err());
    }

    #[test]
    fn every_tool_has_a_schema() {
        for tool in served() {
            assert_eq!(input(&tool)["type"], "object", "{}", tool.name);
        }
    }
}
