#!/usr/bin/env bash
# Measures and slows real programs with the real tools. Only for machines that are thrown away afterwards.
set -euo pipefail
repo=$PWD
playproof=$repo/target/debug/playproof
work=$(mktemp -d)
export PLAYPROOF_HOME=$work
measured_by() {
  cat "$work/result.json"; echo
  grep -q "\"frame_source\": *\"$1\"" "$work/result.json"
  grep -Eq '"fps": *[0-9]+' "$work/result.json"
  grep -q '"failures": *0' "$work/result.json"
}

if [ "$(uname -s)" = Linux ]; then
  sudo apt-get update -q
  sudo apt-get install -yq mangohud vulkan-tools mesa-vulkan-drivers xvfb
  echo "== MangoHud measures vkcube"
  xvfb-run -a "$playproof" --json bench --runs 2 --warmup 3 --duration 5 -- vkcube > "$work/result.json" || true
  measured_by mangohud
  exit
fi

export PLAYPROOF_HOME=$(cygpath -w "$work")
"$playproof" doctor --install presentmon clumsy godot > /dev/null
echo "== PresentMon measures a Godot game"
"$playproof" --json bench "$repo/tests/godot_game" --runs 2 --warmup 6 --duration 5 -- godot --path . --rendering-driver d3d12 > "$work/result.json" || true
measured_by presentmon

echo "== clumsy slows the network, and it is fast again afterwards"
lag() { ping -n 4 127.0.0.1 | tr -d '\r' | sed -n 's/.*Average = \([0-9]*\)ms.*/\1/p'; }
before=$(lag)
"$playproof" throttle --lag 100 --allow-system-changes -- ping -n 6 127.0.0.1 2>&1 | tr -d '\r' | tee "$work/slow.txt"
slow=$(sed -n 's/.*Average = \([0-9]*\)ms.*/\1/p' "$work/slow.txt")
after=$(lag)
echo "ping: $before ms, then $slow ms, then $after ms"
[ "$slow" -ge 80 ] && [ "$after" -lt 20 ]
