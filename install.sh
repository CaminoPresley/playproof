#!/bin/sh
# Installs or updates playproof in ~/playproof (or $PLAYPROOF_HOME). Keeps your extensions/ and tools/.
set -eu
home=${PLAYPROOF_HOME:-$HOME/playproof}
case "$home" in /*) ;; *) home=$PWD/$home ;; esac
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) name=macos-arm64 ;;
  Darwin-x86_64) name=macos-x64 ;;
  Linux-x86_64) name=linux-x64 ;;
  Linux-aarch64 | Linux-arm64) name=linux-arm64 ;;
  *) echo "playproof has no build for this system. Build it from source: cargo build --release" >&2; exit 1 ;;
esac
# Never write into a folder that holds something else, such as a clone of the source or a shared `bin`.
there=
if [ -e "$home" ] || [ -L "$home" ]; then
  there=$(ls -A "$home/") || { echo "$home cannot be read. Set PLAYPROOF_HOME to another folder." >&2; exit 1; }
fi
if [ -n "$there" ] && { [ ! -f "$home/.playproof" ] || [ -e "$home/.git" ]; }; then
  echo "$home already holds something that is not an installed playproof. Set PLAYPROOF_HOME to another folder." >&2
  exit 1
fi
command -v unzip > /dev/null || { echo "playproof's installer needs unzip." >&2; exit 1; }
from=${PLAYPROOF_RELEASE:-https://github.com/CaminoPresley/playproof/releases/latest/download}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "Downloading playproof for $name"
curl -fsSL "$from/playproof-$name.zip" -o "$work/playproof-$name.zip"
curl -fsSL "$from/SHA256SUMS" -o "$work/SHA256SUMS"
cd "$work"
grep " playproof-$name.zip\$" SHA256SUMS > wanted
if command -v sha256sum > /dev/null; then sha256sum -c wanted > /dev/null; else shasum -a 256 -c wanted > /dev/null; fi
unzip -q "playproof-$name.zip"
mkdir -p "$home"
mv playproof/.playproof "$home/"
for item in playproof/* ; do
  part=$(basename "$item")
  if [ "$part" = extensions ]; then
    mkdir -p "$home/extensions" && cp playproof/extensions/README.md "$home/extensions/"
  else
    rm -rf "${home:?}/$part" && mv "$item" "$home/$part"
  fi
done
"$home/bin/playproof" --version
echo "Installed in $home. Tell your agent: read $home/AGENTS.md"
