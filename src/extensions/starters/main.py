"""A playproof extension. playproof starts it, sends one JSON request and reads one JSON reply.

Only the reply may go to stdout. Print anything else with print(..., file=sys.stderr).
"""
import json
import os
import sys

SOURCE_FILES = (".cs", ".cpp", ".h", ".gd", ".rs", ".lua", ".luau", ".js", ".ts", ".gml", ".py", ".java")
SKIPPED_FOLDERS = {"node_modules", "target", "Library", "obj", "bin", "build"}


def scan(root):
    for folder, folders, files in os.walk(root):
        folders[:] = [name for name in folders if name not in SKIPPED_FOLDERS and not name.startswith(".")]
        for name in files:
            path = os.path.join(folder, name)
            if not name.endswith(SOURCE_FILES) or not os.path.isfile(path):
                continue
            with open(path, encoding="utf-8", errors="replace") as file:
                for number, line in enumerate(file, 1):
                    column = line.find("FIXME")
                    if column >= 0:
                        yield {
                            "rule": "NAME-fixme",
                            "category": "bug",  # race, bug or performance
                            "severity": "low",  # low, medium or high
                            "message": "A FIXME note was left in the code.",
                            "help": "Fix what the note describes, then delete it.",
                            "file": os.path.relpath(path, root),
                            "line": number,
                            "column": column + 1,
                            "snippet": line.strip(),
                        }


def main():
    # {"api":1, "action":"scan", "project":{"root":"/path/to/game","engine":"unity"}, "args":[]}
    request = json.load(sys.stdin)
    root = request["project"]["root"]
    if request["action"] == "scan":
        reply = {"findings": list(scan(root))}
    elif request["action"] == "command":
        # `playproof ext run NAME one two` arrives here with args ["one", "two"].
        reply = {"output": f"NAME got {json.dumps(request['args'])} for {root}"}
    else:
        sys.exit(f"unknown action {request['action']}")
    json.dump(reply, sys.stdout)


main()
