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
  # Only the package for Intel Macs is built on a machine that may not run it.
  case "$(uname -sm) $zip" in
    "Darwin arm64 "*playproof-macos-x64.zip) echo "This machine cannot run this build; it was only unpacked."; exit 0 ;;
  esac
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

# The installer, from a small web server instead of GitHub: a new install, then an update that keeps the add-on.
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) mine=macos-arm64 ;;
  Linux-x86_64) mine=linux-x64 ;;
  Linux-aarch64) mine=linux-arm64 ;;
  *) mine=windows-x64 ;;
esac
[ "$(basename "$zip")" = "playproof-$mine.zip" ] || exit 0
mkdir "$folder/web" && cp "$zip" "$folder/web/"
(cd "$folder/web" && if command -v sha256sum > /dev/null; then sha256sum ./*.zip; else shasum -a 256 ./*.zip; fi | sed 's|[ *]\./| |' > SHA256SUMS && cat SHA256SUMS)
python=$(command -v python3 || command -v python)
"$python" -m http.server 8765 --bind 127.0.0.1 --directory "$folder/web" > /dev/null 2>&1 &
server=$!
trap 'kill $server' EXIT
sleep 2
export PLAYPROOF_RELEASE=http://127.0.0.1:8765
install() {
  if [ -n "${WINDIR:-}" ]; then
    PLAYPROOF_HOME=$(cygpath -w "$1") powershell -NoProfile -ExecutionPolicy Bypass -File "$repo/install.ps1"
  else
    PLAYPROOF_HOME=$1 sh "$repo/install.sh"
  fi
}
new=$folder/new
install "$new"
"$new/bin/playproof" ext new kept --language python
install "$new"
"$new/bin/playproof" ext list | grep kept
# A Linux without unzip, and one that has only python3.
if [ "$(uname -s)" = Linux ]; then
  for hidden in unzip 'unzip bsdtar'; do
    tools=$(mktemp -d)
    ln -s /usr/bin/* "$tools/"
    for name in $hidden; do rm -f "$tools/$name"; done
    (export PATH="$tools" && install "$folder/without $hidden")
    (cd "$folder/without $hidden" && ./bin/playproof ext new hello --language rust && ./build-extension.sh hello)
  done
fi
# Somebody else's folder must stay as it is.
mkdir -p "$folder/other/bin" && echo mine > "$folder/other/README.md" && cp "$new"/bin/playproof* "$folder/other/bin/"
if install "$folder/other"; then echo "the installer wrote into a folder that is not playproof's"; exit 1; fi
grep -q mine "$folder/other/README.md"
[ "$(find "$folder/other" -mindepth 1 -maxdepth 1 | wc -l)" -eq 2 ]
echo "The installer works."
