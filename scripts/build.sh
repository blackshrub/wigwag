#!/bin/sh
# Builds the program people run, with link-time optimization.
#   quick    for trying a change: 30 seconds instead of minutes, but a larger program
#   measure  for benchmarks: like the real one, without link-time optimization
set -eu
cd "$(dirname "$0")/.."
# A panic ends the program, so the tables for unwinding are 3.5 MB that nothing reads.
export RUSTFLAGS="-C force-unwind-tables=no"
case "${1:-}" in
  quick) set -- --config 'profile.release.package.wigwag.codegen-units=128' --config 'profile.release.package.wigwag.incremental=true' ;;
  measure) set -- ;;
  *) exec cargo build --release ;;
esac
exec cargo build --release --config 'profile.release.lto=false' --config 'profile.release.codegen-units=16' "$@"
