#!/bin/sh
# Builds one extension: ./build-extension.sh <name>
# Rust becomes a real program in extensions/<name>/bin. Scripts are only checked for errors.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ $# -ne 1 ]; then
    echo "usage: ./build-extension.sh <name>" >&2
    exit 2
fi
# A release has bin/. In a checkout of the source the program is in target/.
for program in "$here/bin/playproof" "$here/target/release/playproof" "$here/target/debug/playproof"; do
    if [ -x "$program" ]; then
        PLAYPROOF_HOME=$here exec "$program" ext build "$1"
    fi
done
echo "error: $here/bin/playproof is missing. Unpack the whole release, or run cargo build --release first" >&2
exit 2
