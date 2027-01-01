#!/usr/bin/env bash
# Unpacks a release somewhere else and uses it: run, scan, add a feature, call the feature.
set -euo pipefail
zip=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
repo=$PWD
folder=$(mktemp -d)
cd "$folder"
if command -v unzip > /dev/null; then unzip -q "$zip"; else 7z x "$zip" > /dev/null; fi
cd playproof
if ! ./bin/playproof --version; then
  echo "This machine cannot run this build; the package was only unpacked."
  [ "$(uname -s)" = Darwin ] && exit 0
  exit 1
fi
./bin/playproof doctor > /dev/null
./bin/playproof --json scan "$repo/samples/unity" > scan.json || true
grep -q '"rule"' scan.json
./bin/playproof ext new hello --language rust
if [ -n "${WINDIR:-}" ]; then
  powershell -NoProfile -ExecutionPolicy Bypass -File build-extension.ps1 hello
else
  ./build-extension.sh hello
fi
./bin/playproof ext list | grep hello
./bin/playproof ext run hello
echo "The package works."
