#!/bin/sh
# Installs or updates playproof in ~/playproof (or $PLAYPROOF_HOME). Keeps your extensions/ and tools/.
set -eu
home=${PLAYPROOF_HOME:-$HOME/playproof}
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) name=macos-arm64 ;;
  Darwin-x86_64) name=macos-x64 ;;
  Linux-x86_64) name=linux-x64 ;;
  Linux-aarch64 | Linux-arm64) name=linux-arm64 ;;
  *) echo "playproof has no build for this system. Build it from source: cargo build --release" >&2; exit 1 ;;
esac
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
