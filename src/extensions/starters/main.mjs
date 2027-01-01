// A playproof extension. playproof starts it, sends one JSON request and reads one JSON reply.
// Only the reply may go to stdout. Print anything else with console.error.
import { readFileSync, readdirSync } from "node:fs";
import { extname, join, relative } from "node:path";

const SOURCE_FILES = [".cs", ".cpp", ".h", ".gd", ".rs", ".lua", ".luau", ".js", ".ts", ".gml", ".py", ".java"];
const SKIPPED_FOLDERS = ["node_modules", "target", "Library", "obj", "bin", "build"];

function scan(root, folder = root, findings = []) {
  for (const entry of readdirSync(folder, { withFileTypes: true })) {
    const path = join(folder, entry.name);
    if (entry.isDirectory() && !entry.name.startsWith(".") && !SKIPPED_FOLDERS.includes(entry.name)) {
      scan(root, path, findings);
    }
    if (!entry.isFile() || !SOURCE_FILES.includes(extname(entry.name))) continue;
    readFileSync(path, "utf8").split("\n").forEach((line, index) => {
      const column = line.indexOf("FIXME");
      if (column < 0) return;
      findings.push({
        rule: "NAME-fixme",
        category: "bug", // race, bug or performance
        severity: "low", // low, medium or high
        message: "A FIXME note was left in the code.",
        help: "Fix what the note describes, then delete it.",
        file: relative(root, path),
        line: index + 1,
        column: column + 1,
        snippet: line.trim(),
      });
    });
  }
  return findings;
}

// {"api":1, "action":"scan", "project":{"root":"/path/to/game","engine":"unity"}, "args":[]}
const request = JSON.parse(readFileSync(0, "utf8"));
const root = request.project.root;
let reply;
if (request.action === "scan") {
  reply = { findings: scan(root) };
} else if (request.action === "command") {
  // `playproof ext run NAME one two` arrives here with args ["one", "two"].
  reply = { output: `NAME got ${JSON.stringify(request.args)} for ${root}` };
} else {
  throw new Error(`unknown action ${request.action}`);
}
process.stdout.write(JSON.stringify(reply));
