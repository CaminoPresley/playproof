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
  echo "== MangoHud under sudo, where the game must not run as root"
  # shellcheck disable=SC2016
  xvfb-run -a sh -c 'sudo env "PATH=$PATH" "PLAYPROOF_HOME=$PLAYPROOF_HOME" "DISPLAY=$DISPLAY" "XAUTHORITY=$XAUTHORITY" \
    "$0" --json bench --runs 1 --warmup 3 --duration 3 -- vkcube' "$playproof" > "$work/result.json" || true
  measured_by mangohud
  echo "== Under sudo the game is slowed as the real user, not as root"
  sudo apt-get install -yq passt iproute2
  limits=("" "--cpu 50" "--lag 100" "--cpu 50 --lag 100")
  sudo modprobe sch_netem || { echo "no netem in this kernel, so without lag"; limits=("" "--cpu 50"); }
  for limit in "${limits[@]}"; do
    # shellcheck disable=SC2016,SC2086
    sudo env "PATH=$PATH" "$playproof" throttle $limit -- \
      sh -c 'echo "$(id -u) $HOME $(ping -c 3 127.0.0.1 | sed -n "s|^rtt[^=]*= [0-9.]*/\([0-9]*\).*|\1|p")"' > "$work/who.txt" 2>&1 || true
    cat "$work/who.txt"
    grep -q "$(id -u) $HOME" "$work/who.txt"
    case "$limit" in *lag*) grep -Eq "$HOME 1[0-9][0-9]" "$work/who.txt" ;; esac
  done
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
