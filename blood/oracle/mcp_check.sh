#!/bin/sh
# Compares the Blood packages `mcp` and `webmcp` with the Rust crates: both builds run the same steps
# against scripted servers on loopback, and must give the same results and send the same messages.
#
#   blood/oracle/mcp_check.sh WORK_DIR [CASE...]
#
# WORK_DIR gets the Blood program and both sides of every case. Set CARGO_TARGET_DIR to keep the Rust
# build elsewhere. A CASE runs only the cases whose names start with it.
set -eu
work=$1
shift
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"
work=$(cd "$work" && pwd)
target=${CARGO_TARGET_DIR:-$here/rust-mcp/target}
(cd "$here/rust-mcp" && CARGO_TARGET_DIR="$target" cargo build --release --quiet --locked)
(cd "$here/.." && blood build oracle.mcp.main -o "$work/mcp-cases" >/dev/null)
python3 "$here/mcp_cases.py" "$target/release/mcp-oracle" "$work/mcp-cases" "$work" "$@"
