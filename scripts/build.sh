#!/bin/sh
# Builds the program people run, with link-time optimization.
#   quick    for trying a change: 30 seconds instead of minutes, but a larger program
#   measure  for benchmarks: like the real one, without link-time optimization
set -eu
cd "$(dirname "$0")/.."
# The dashboard becomes part of the program. It is made again when something in web/ is newer than the last time.
if [ ! -f web/dist/index.html ] || [ -n "$(find web/src web/public web/index.html web/package.json -newer web/dist/index.html)" ]; then
  if command -v npx >/dev/null; then
    (cd web && npx --yes pnpm@12.23.0 install --frozen-lockfile --silent && npx pnpm@12.23.0 run --silent build)
  else
    echo "Node.js 22 or later is not here, so this program gets no dashboard." >&2
  fi
fi
# A panic ends the program, so the tables for unwinding are 3.5 MB that nothing reads.
export RUSTFLAGS="-C force-unwind-tables=no"
case "${1:-}" in
  quick) set -- --config 'profile.release.package.wigwag.codegen-units=128' --config 'profile.release.package.wigwag.incremental=true' ;;
  measure) set -- ;;
  *) exec cargo build --release ;;
esac
exec cargo build --release --config 'profile.release.lto=false' --config 'profile.release.codegen-units=16' "$@"
