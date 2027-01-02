#!/usr/bin/env bash
# Makes dist/playproof-<system>.zip: the program, its source and everything an agent needs to extend it.
set -euo pipefail
name=$1 built=$2
program=playproof
[ -f "$built/playproof.exe" ] && program=playproof.exe
out=dist/playproof
rm -rf "$out" "dist/playproof-$name.zip"
mkdir -p "$out/bin" "$out/extensions"
cp "$built/$program" "$out/bin/"
# The installers write only into a folder with this file.
echo "playproof is installed in this folder. An update replaces everything but extensions and tools." > "$out/.playproof"
cp AGENTS.md README.md LICENSE THIRD-PARTY-LICENSES.html build-extension.sh build-extension.ps1 "$out/"
cp extensions/README.md "$out/extensions/"
# The source, to read or to build: nothing in it is needed to run the program.
cp -R src rules openevolve Cargo.toml Cargo.lock DEVELOPING.md "$out/"
find "$out" -name __pycache__ -type d -prune -exec rm -rf {} +
chmod +x "$out/build-extension.sh" "$out/bin/$program"
cd dist
if command -v zip > /dev/null; then zip -qr "playproof-$name.zip" playproof; else 7z a -tzip "playproof-$name.zip" playproof > /dev/null; fi
rm -rf playproof
ls -l "playproof-$name.zip"
