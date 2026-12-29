#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Builds the tests for Debian and runs them in throwaway containers without network, with the four rights a wall needs and no more.
# Each test program gets a container of its own, side by side. Usage: tests/run.sh [name of a test]
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
out="$root/target/wall-debian"; mkdir -p "$out"
docker run --rm --user "$(id -u):$(id -g)" -e CARGO_HOME=/out/cargo -e CARGO_TARGET_DIR=/out -v "$root:/src:ro" -v "$out:/out" -w /src \
  rust:1-slim-bookworm cargo test --locked -q -p nuah-wall --no-run --message-format=json-render-diagnostics > "$out/built.json"
try=$(grep '"test":false},"features"' "$out/built.json" | grep -o '"executable":"[^"]*nuah.wall.try[^"]*"' | cut -d'"' -f4 | head -1)
[ -n "$try" ] || { echo "the program that tries to break out was not built"; exit 1; }
pids=""; names=""
for t in $(grep '"test":true},"features"' "$out/built.json" | grep -o '"executable":"[^"]*"' | cut -d'"' -f4); do
  ( docker run --rm --init --network none --cap-drop ALL --cap-add SETUID --cap-add SETGID --cap-add CHOWN --cap-add KILL \
      --security-opt no-new-privileges --security-opt writable-cgroups=true --memory 3g --pids-limit 2000 -v "$out:/out:ro" -e NUAH_WALL_TRY="$try" \
      python:3.13-slim-bookworm "$t" --include-ignored "$@" > "$out/$(basename "$t").said" 2>&1 ) & pids="$pids $!"; names="$names $(basename "$t").said"
done
[ -n "$names" ] || { echo "no test was built"; exit 1; }
bad=0; for p in $pids; do wait "$p" || bad=1; done
cd "$out"; cat $names; exit $bad
