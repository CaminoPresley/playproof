//! A real MCP conversation over stdio with `playproof mcp`.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

struct Client {
    server: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
}

impl Client {
    fn connect(home: &Path) -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_playproof"))
            .arg("mcp")
            .env("PLAYPROOF_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, messages) = channel();
        let stdout = BufReader::new(server.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                // Anything on stdout that is not a message breaks clients, so it must fail the test.
                let message = serde_json::from_str(&line).unwrap_or_else(|_| json!({ "not a message": line }));
                if send.send(message).is_err() {
                    return;
                }
            }
        });
        let stdin = server.stdin.take();
        let mut client = Self { server, stdin, messages };
        let about = json!({
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" }
        });
        client.send(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": about }));
        let (hello, _) = client.answer(0);
        assert_eq!(hello["result"]["serverInfo"]["name"], "playproof", "{hello}");
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn start(&mut self, id: u64, tool: &str, arguments: Value) {
        let params = json!({ "name": tool, "arguments": arguments, "_meta": { "progressToken": id } });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params }));
    }

    fn next(&self) -> Value {
        let message = self.messages.recv_timeout(Duration::from_secs(60)).expect("no message from the server");
        assert!(message.get("not a message").is_none(), "{message}");
        message
    }

    /// Waits for one answer. Also returns the progress messages that came before it.
    fn answer(&self, id: u64) -> (Value, Vec<String>) {
        let mut progress = vec![];
        loop {
            let message = self.next();
            if message["method"] == "notifications/progress" {
                progress.push(message["params"]["message"].as_str().unwrap().to_string());
            } else if message["id"] == id {
                return (message, progress);
            }
        }
    }

    /// Calls a tool and returns whether it failed, and its text.
    fn call(&mut self, id: u64, tool: &str, arguments: Value) -> (bool, String) {
        self.start(id, tool, arguments);
        let (answer, _) = self.answer(id);
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}"));
        (result["isError"] == true, text.into())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

/// An extension that works for 30 seconds and writes `alive` all the time. False when there is no Python.
fn add_slow_extension(home: &Path) -> bool {
    if which::which(if cfg!(windows) { "python" } else { "python3" }).is_err() {
        eprintln!("skipped: python is not installed");
        return false;
    }
    let folder = home.join("extensions/slow");
    std::fs::create_dir_all(&folder).unwrap();
    let about = "name = 'slow'\nversion = '1'\napi = 1\ncommand = ['python', 'main.py']\nprovides = ['command']\n";
    std::fs::write(folder.join("extension.toml"), about).unwrap();
    let code = "import time\n\
                for step in range(300):\n    open('alive', 'w').write(str(step))\n    time.sleep(0.1)\n\
                print('{}')\n";
    std::fs::write(folder.join("main.py"), code).unwrap();
    true
}

fn wait_for_start(home: &Path) {
    let end = Instant::now() + Duration::from_secs(30);
    while !home.join("extensions/slow/alive").exists() {
        assert!(Instant::now() < end, "the slow extension did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The program must end well before its 30 seconds are over.
fn assert_stops(home: &Path) {
    let step = || std::fs::read_to_string(home.join("extensions/slow/alive")).unwrap_or_default();
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let before = step();
        std::thread::sleep(Duration::from_millis(1500));
        if step() == before {
            return;
        }
        assert!(Instant::now() < end, "the program is still running");
    }
}

#[test]
fn the_tools_are_few_and_say_what_they_do() {
    let home = tempfile::tempdir().unwrap();
    let mut client = Client::connect(home.path());
    client.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let (answer, _) = client.answer(1);
    let tools = answer["result"]["tools"].as_array().unwrap();
    assert!(tools.len() <= 10, "{}", tools.len());
    for tool in tools {
        let (name, about) = (&tool["name"], tool["description"].as_str().unwrap());
        assert!(about.len() > 80, "{name}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
        let runs = ["RUNS THE GAME", "BUILD", "AND RUNS"].iter().any(|words| about.contains(words));
        assert_eq!(tool["annotations"]["destructiveHint"], runs, "{name}");
    }
    let read_only: Vec<_> = tools.iter().filter(|it| it["annotations"]["readOnlyHint"] == true).collect();
    assert_eq!(read_only.iter().map(|it| &it["name"]).collect::<Vec<_>>(), ["scan"]);
}

#[test]
fn a_call_gives_the_answer_of_the_command_line() {
    let home = tempfile::tempdir().unwrap();
    let mut client = Client::connect(home.path());
    let new = json!({ "subcommand": "new", "name": "mine", "language": "python" });
    let (failed, text) = client.call(1, "ext", new.clone());
    assert!(!failed && home.path().join("extensions/mine/main.py").exists(), "{text}");

    let (_, text) = client.call(2, "ext", json!({ "subcommand": "list" }));
    let same = Command::new(env!("CARGO_BIN_EXE_playproof"))
        .args(["--json", "ext", "list"])
        .env("PLAYPROOF_HOME", home.path())
        .output()
        .unwrap();
    let (answer, same): (Value, Value) =
        (serde_json::from_str(&text).unwrap(), serde_json::from_slice(&same.stdout).unwrap());
    assert_eq!(answer, same);

    let (failed, text) = client.call(3, "ext", new);
    assert!(failed && text.contains("exists already"), "{text}");
    let (failed, text) = client.call(4, "ext", json!({ "subcommand": "list", "colour": "red" }));
    assert!(failed && text.contains("no option colour"), "{text}");

    // A command works on the folder that the agent names.
    let game = home.path().join("game");
    std::fs::create_dir(&game).unwrap();
    std::fs::write(game.join("Player.cs"), "// FIXME").unwrap();
    if which::which(if cfg!(windows) { "python" } else { "python3" }).is_ok() {
        let run = json!({ "subcommand": "run", "name": "mine", "action": "scan", "run_in": game });
        let (failed, text) = client.call(6, "ext", run);
        assert!(!failed && text.contains("Player.cs"), "{text}");
    }
    let (failed, text) = client.call(7, "ext", json!({ "subcommand": "list", "run_in": "/no/such/folder" }));
    assert!(failed && text.contains("is not a folder"), "{text}");

    // The answer "no" is an answer, not a failure.
    std::fs::create_dir(home.path().join("extensions/empty")).unwrap();
    client.start(5, "ext", json!({ "subcommand": "check", "name": "empty" }));
    let (answer, _) = client.answer(5);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert!(answer["result"]["content"][1]["text"].as_str().unwrap().contains("answer is no"), "{answer}");
}

#[test]
fn a_long_call_shows_progress_and_stops_in_time() {
    let home = tempfile::tempdir().unwrap();
    if !add_slow_extension(home.path()) {
        return;
    }
    let mut client = Client::connect(home.path());
    client.start(1, "ext", json!({ "subcommand": "run", "name": "slow", "timeout_seconds": 4 }));
    // Other calls are answered meanwhile.
    assert!(!client.call(2, "ext", json!({ "subcommand": "list" })).0);
    let (answer, progress) = client.answer(1);
    assert!(!progress.is_empty());
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("did not finish within 4 seconds"), "{text}");
    assert_stops(home.path());
}

#[test]
fn a_cancelled_call_stops_its_programs() {
    let home = tempfile::tempdir().unwrap();
    if !add_slow_extension(home.path()) {
        return;
    }
    let mut client = Client::connect(home.path());
    client.start(1, "ext", json!({ "subcommand": "run", "name": "slow" }));
    wait_for_start(home.path());
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }));
    assert_stops(home.path());
    assert!(!client.call(2, "ext", json!({ "subcommand": "list" })).0);
}

#[test]
fn a_client_that_leaves_takes_its_programs_with_it() {
    let home = tempfile::tempdir().unwrap();
    if !add_slow_extension(home.path()) {
        return;
    }
    let mut client = Client::connect(home.path());
    client.start(1, "ext", json!({ "subcommand": "run", "name": "slow" }));
    wait_for_start(home.path());
    client.stdin = None;
    assert!(client.server.wait().unwrap().success());
    assert_stops(home.path());
}
