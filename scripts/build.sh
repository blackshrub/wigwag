#!/bin/sh
# Builds the program people run. `quick` leaves out link-time optimization, for measuring and trying a change.
set -eu
cd "$(dirname "$0")/.."
# A panic ends the program, so the tables for unwinding are 3.5 MB that nothing reads.
export RUSTFLAGS="-C force-unwind-tables=no"
if [ "${1:-}" = quick ]; then
  exec cargo build --release --config 'profile.release.lto=false' --config 'profile.release.codegen-units=16'
fi
exec cargo build --release
